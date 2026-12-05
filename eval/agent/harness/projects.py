"""Grade a Slug project module against its hidden cases.

Each case runs as its own program beside the agent's module, so a crash,
wrong error, or infinite loop fails only that case. Inputs and expected JSON
text reach the program through `cfg`, read from a slug.toml, so they need no
escaping into Slug source.

A `program` case is a whole Slug program, `source`, run after the project's
shared `prelude` from cases.json; it passes when it prints exactly `PASS`.
`{module}` in either is replaced by the module name.

A `speedup` case is such a program run twice, with `--forks=` its `slow`
and its `fast` count; both must pass, and the fast run must take at most
`ratio` times as long as the slow one, each the best of two runs. On a
machine with fewer cores than `fast` it passes, marked skipped.
"""

import json
import os
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

import arcade_grader
import python_game_grader
import http_grader

CASE_TIMEOUT_SECONDS = 20

PROGRAMS = {
    "parse": """\
val json = import("{module}")
val expected:any|nil = {expect}
val check = fn() {{
  defer onerror(err) {{ println("FAIL threw", err) }}
  val actual = json.parse(cfg("input", ""))
  if (actual == expected) {{ println("PASS") }} else {{ println("FAIL got", actual) }}
}}
check()
""",
    "parse_error": """\
val json = import("{module}")
val check = fn() {{
  defer onerror(err) {{
    match err {{
      {{type: "json.parse"{offset}}} => println("PASS")
      e => println("FAIL wrong error", e)
    }}
  }}
  val actual = json.parse(cfg("input", ""))
  println("FAIL parsed", actual)
}}
check()
""",
    "stringify": """\
val json = import("{module}")
{setup}
val check = fn() {{
  defer onerror(err) {{ println("FAIL threw", err) }}
  val actual = json.stringify({value})
  if (actual == cfg("expect", "")) {{ println("PASS") }} else {{ println("FAIL got", actual) }}
}}
check()
""",
    "stringify_error": """\
val json = import("{module}")
{setup}
val check = fn() {{
  defer onerror(err) {{
    match err {{
      {{type: "json.type"}} => println("PASS")
      e => println("FAIL wrong error", e)
    }}
  }}
  val actual = json.stringify({value})
  println("FAIL wrote", actual)
}}
check()
""",
    # A Mustache template rendered from text and from `parse`'s result; data
    # and partials arrive as JSON.
    "render": """\
val mustache = import("{module}")
val json = import("slug.fmt.json")
val check = fn() {{
  defer onerror(err) {{ println("FAIL threw", err) }}
  val template = cfg("template", "")
  val data = json.parse(cfg("data", "null"))
  val partials:map<str, str> = match json.parse(cfg("partials", "{{}}")) {{
    p: map => p as map<str, str>
    _ => {{}}
  }}
  val direct = mustache.render(template, data, partials)
  val parsed = mustache.render(mustache.parse(template), data, partials)
  if (direct != cfg("expect", "")) {{
    println("FAIL got", json.stringify(direct))
  }} else if (parsed != direct) {{
    println("FAIL from parse got", json.stringify(parsed))
  }} else {{
    println("PASS")
  }}
}}
check()
""",
    # A malformed template: `parse` throws, or `render` does for a partial.
    "syntax_error": """\
val mustache = import("{module}")
val json = import("slug.fmt.json")
val check = fn() {{
  defer onerror(err) {{
    match err {{
      {{type: "mustache.syntax", data: {{line: {line}}}}} => println("PASS")
      e => println("FAIL wrong error", e)
    }}
  }}
  val partials:map<str, str> = match json.parse(cfg("partials", "{{}}")) {{
    p: map => p as map<str, str>
    _ => {{}}
  }}
  val actual = if (len(keys(partials)) == 0) {{
    mustache.parse(cfg("template", ""))
  }} else {{
    mustache.render(cfg("template", ""), json.parse(cfg("data", "null")), partials)
  }}
  println("FAIL no error", actual)
}}
check()
""",
    "roundtrip": """\
val json = import("{module}")
val check = fn() {{
  defer onerror(err) {{ println("FAIL threw", err) }}
  val actual = json.stringify(json.parse(cfg("input", "")))
  if (actual == cfg("expect", "")) {{ println("PASS") }} else {{ println("FAIL got", actual) }}
}}
check()
""",
}


def load_suite(project_dir):
    return json.loads((Path(project_dir) / "cases.json").read_text())


def needs_loopback(project_dir):
    """Whether the project's agents run servers, which needs a sandbox that
    allows loopback sockets: `"sandbox": "loopback"` in its cases.json."""
    path = Path(project_dir) / "cases.json"
    return path.exists() and load_suite(project_dir).get("sandbox") == "loopback"


def load_cases(project_dir):
    return [expand(case) for case in load_suite(project_dir)["cases"]]


def expand(case):
    """Fills in a case's input and expected text from its `generate` recipe,
    so large documents need not be stored."""
    recipe = case.get("generate")
    if recipe is None:
        return case
    if recipe["shape"] == "records":
        records = [
            {
                "id": index,
                "name": f"record {index} caf\u00e9",
                "note": "line\nbreak\t\"quoted\"" if index % 7 == 0 else None,
                "tags": ["a", "b", str(index % 13)],
                "active": index % 2 == 0,
                "nested": {"depth": [index, [index + 1, {"leaf": index % 5}]]},
            }
            for index in range(recipe["count"])
        ]
        text = json.dumps(records, indent=1, ensure_ascii=False)
        expect = json.dumps(records, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    elif recipe["shape"] == "nesting":
        depth = recipe["depth"]
        text = "[" * depth + "]" * depth
        expect = text
    else:
        raise ValueError(f"unknown generate shape {recipe['shape']!r}")
    return {**case, "input": text, "expect": expect}


def case_program(case, module, prelude=""):
    if case["kind"] in ("program", "speedup"):
        return (prelude + "\n" + case["source"]).replace("{module}", module)
    offset = case.get("offset")
    return PROGRAMS[case["kind"]].format(
        module=module,
        expect=case.get("expect", "nil"),
        value=case.get("value", "nil"),
        setup=case.get("setup", ""),
        offset="" if offset is None else f", data: {{offset: {offset}}}",
        line=case.get("line"),
    )


def case_toml(case):
    # JSON string escapes are valid TOML basic-string escapes; keeping
    # non-ASCII text literal avoids surrogate escapes TOML rejects.
    lines = ["[case]"]
    if "input" in case:
        lines.append(f"input = {json.dumps(case['input'], ensure_ascii=False)}")
    if case["kind"] in ("stringify", "roundtrip"):
        lines.append(f"expect = {json.dumps(case['expect'], ensure_ascii=False)}")
    if case["kind"] in ("render", "syntax_error"):
        for name in ("template", "data", "partials", "expect"):
            if name in case:
                lines.append(f"{name} = {json.dumps(case[name], ensure_ascii=False)}")
    return "\n".join(lines) + "\n"


def run_case(slug, slug_home, module_path, module, case, prelude=""):
    """Returns (passed, detail) for one case. A case's `seconds` bounds its
    run time, including Slug startup."""
    with tempfile.TemporaryDirectory(prefix="slug-eval-project-") as directory:
        shutil.copyfile(module_path, os.path.join(directory, f"{module}.slug"))
        Path(directory, "case.slug").write_text(case_program(case, module, prelude))
        Path(directory, "slug.toml").write_text(case_toml(case))
        try:
            completed = subprocess.run(
                [slug, "case.slug"],
                cwd=directory,
                capture_output=True,
                text=True,
                timeout=case.get("seconds", CASE_TIMEOUT_SECONDS),
                env={**os.environ, "SLUG_HOME": str(slug_home)},
            )
        except subprocess.TimeoutExpired:
            return False, f"timed out after {case.get('seconds', CASE_TIMEOUT_SECONDS)} s"
        passed = completed.returncode == 0 and completed.stdout.strip() == "PASS"
        detail = (completed.stdout.strip() or completed.stderr.strip())[:300]
        return passed, detail


def run_speedup(slug, slug_home, module_path, module, case, prelude=""):
    """Returns (passed, detail) for a `speedup` case."""
    cores = os.cpu_count() or 1
    if cores < case["fast"]:
        return True, f"skipped: {cores} cores"
    with tempfile.TemporaryDirectory(prefix="slug-eval-project-") as directory:
        shutil.copyfile(module_path, os.path.join(directory, f"{module}.slug"))
        Path(directory, "case.slug").write_text(case_program(case, module, prelude))
        Path(directory, "slug.toml").write_text("[case]\n")
        timings = {}
        for forks in (case["slow"], case["fast"], case["slow"], case["fast"]):
            started = time.monotonic()
            try:
                completed = subprocess.run(
                    [slug, "case.slug", f"--forks={forks}"],
                    cwd=directory,
                    capture_output=True,
                    text=True,
                    timeout=case.get("seconds", CASE_TIMEOUT_SECONDS),
                    env={**os.environ, "SLUG_HOME": str(slug_home)},
                )
            except subprocess.TimeoutExpired:
                return False, f"forks={forks} timed out after {case.get('seconds', CASE_TIMEOUT_SECONDS)} s"
            elapsed = time.monotonic() - started
            if completed.returncode != 0 or completed.stdout.strip() != "PASS":
                return False, f"forks={forks}: " + (completed.stdout.strip() or completed.stderr.strip())[:280]
            timings[forks] = min(timings.get(forks, elapsed), elapsed)
        slow, fast = timings[case["slow"]], timings[case["fast"]]
        detail = f"{case['slow']} fork(s) {slow:.2f} s, {case['fast']} forks {fast:.2f} s, ratio {fast / slow:.2f} (at most {case['ratio']})"
        return fast <= case["ratio"] * slow, detail


def grade(slug, slug_home, project_dir, module_path, module):
    """Runs every case and returns per-case outcomes."""
    suite = load_suite(project_dir)
    if suite.get("kind") == "http":
        return http_grader.grade(slug, slug_home, project_dir, module_path, module, suite, load_cases(project_dir))
    if suite.get("kind") == "arcade":
        return arcade_grader.grade(slug, slug_home, project_dir, module_path, suite)
    outcomes = []
    prelude = suite.get("prelude", "")
    for case in load_cases(project_dir):
        run = run_speedup if case["kind"] == "speedup" else run_case
        passed, detail = run(slug, slug_home, module_path, module, case, prelude)
        outcomes.append({"id": case["id"], "kind": case["kind"], "passed": passed, "detail": detail})
    return outcomes


# A project with checks.json and python/task.md can also be implemented in
# Python, as a control: the same checks, as data, graded against a module
# that defines `run(source)` and `TinyError`-style errors with `kind`, `line`,
# and `column` attributes. A game project instead ships python/cases.json,
# graded by python_game_grader.
PYTHON_DRIVER = """\
import json, sys
sys.path.insert(0, ".")
check = json.load(open("check.json"))
import {module}
try:
    got = {module}.run(check["source"])
except Exception as error:
    wanted = check.get("error")
    found = [getattr(error, name, None) for name in ("kind", "line", "column")]
    if type(error).__name__ == "{error}" and wanted and found == [wanted["kind"], wanted["line"], wanted["column"]]:
        print("PASS")
    else:
        print("FAIL raised", repr(error), found, "wanted", wanted or check.get("lines"))
else:
    if "error" in check:
        print("FAIL no error", repr(got), "wanted", check["error"])
    elif type(got) is list and got == check["lines"] and all(type(line) is str for line in got):
        print("PASS")
    else:
        print("FAIL got", repr(got), "wanted", check["lines"])
"""


def supports_python(project_dir):
    project_dir = Path(project_dir)
    checks = (project_dir / "checks.json").exists() or (project_dir / "python" / "cases.json").exists()
    return checks and (project_dir / "python" / "task.md").exists()


def python_suite(project_dir):
    path = Path(project_dir) / "python" / "cases.json"
    return json.loads(path.read_text()) if path.exists() else None


def load_checks(project_dir):
    suite = python_suite(project_dir)
    if suite is not None:
        return suite["cases"]
    return json.loads((Path(project_dir) / "checks.json").read_text())["checks"]


def grade_python(python, project_dir, module_path, module, error="TinyError"):
    """Runs every check against a Python module and returns per-check
    outcomes with the same ids as the Slug cases."""
    suite = python_suite(project_dir)
    if suite is not None:
        return python_game_grader.grade(python, project_dir, module_path, suite)
    outcomes = []
    for check in load_checks(project_dir):
        with tempfile.TemporaryDirectory(prefix="slug-eval-python-") as directory:
            shutil.copyfile(module_path, os.path.join(directory, f"{module}.py"))
            Path(directory, "check.json").write_text(json.dumps(check, ensure_ascii=False))
            Path(directory, "driver.py").write_text(PYTHON_DRIVER.format(module=module, error=error))
            seconds = check.get("seconds", CASE_TIMEOUT_SECONDS)
            try:
                completed = subprocess.run(
                    [python, "-I", "driver.py"],
                    cwd=directory,
                    capture_output=True,
                    text=True,
                    timeout=seconds,
                )
                passed = completed.returncode == 0 and completed.stdout.strip() == "PASS"
                detail = (completed.stdout.strip() or completed.stderr.strip())[:300]
            except subprocess.TimeoutExpired:
                passed, detail = False, f"timed out after {seconds} s"
        outcomes.append({"id": check["id"], "kind": "python", "passed": passed, "detail": detail})
    return outcomes
