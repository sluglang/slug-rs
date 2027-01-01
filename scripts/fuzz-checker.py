#!/usr/bin/env python3
"""Looks for programs the type checker accepts that then fail with a type error.

Each program takes a value of a random type apart in a few steps, by patterns,
indexing, narrowing, merging, closures and the like, then uses what came out as
a type it may not be. A step is kept only if the checker accepts it, so every
program tests something. If the checker accepts the whole program, running it
must not raise a type error. `as` is checked when the program runs, so its
errors are expected.

    python3 scripts/fuzz-checker.py                 # 3000 programs
    python3 scripts/fuzz-checker.py --count 20000 --start 100000

A seed gives the same program for the same build. The smallest program of each
kind of failure is written to the output directory, and the exit status is 1.

Not covered: imports between modules, channels, `select`, forks, updating a
record or map in a `var`, and bounded type parameters.
"""

import argparse
import collections
import concurrent.futures
import os
import pathlib
import random
import re
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
SCALARS = ["num", "str", "bool"]

PRELUDE = """val {await} = import("slug.channel")
type Node = {a: num, b: Node|nil}
type Chain = ["e"]|["c", num, Chain]
val idf = fn<T>(x:T):T { x }
val firstf = fn<T>(x:list<T>):T { x[0] }
val pickf = fn<T>(x:T, y:T):T { y }
"""

# The ways the last value is used: `X` stands for its name.
USES = [
    f"val out:{value_type} = X\n println(out)"
    for value_type in [
        "num", "str", "bool", "list<num>", "list<str>", "map<str, num>",
        "map<str, str>", "{a: num}", "[num, str]", "num|str", "num|nil",
    ]
] + ["println(X - 1)", "println(!X)", "println(len(X))", "println(X < 2)"]

# Failures a well-typed program may have when it runs.
ALLOWED = re.compile(
    r"destructuring pattern did not match|out of range|out of bounds|missing key"
    r"|no matching case|the converted value"
)


# A type is a tuple of its kind and what it holds.
def gen_type(r, depth=0):
    if r.random() < 0.06:
        return (r.choice(["Node", "Chain"]),)
    if depth >= 2 or r.random() < 0.35:
        return (r.choice(SCALARS + ["nil"]),)
    kind = r.choice(["list", "map", "tuple", "record", "union", "union", "tagged", "optional"])

    def sub():
        return gen_type(r, depth + 1)

    if kind in ("list", "map"):
        return (kind, sub())
    if kind == "tuple":
        return ("tuple", tuple(sub() for _ in range(r.randint(1, 3))))
    if kind == "record":
        return ("record", tuple((name, sub()) for name in r.sample("abc", r.randint(1, 2))))
    if kind == "union":
        return ("union", (sub(), sub()))
    if kind == "optional":
        return ("union", (sub(), ("nil",)))
    if r.random() < 0.5:
        return ("union", tuple(("tuple", (("literal", tag), sub())) for tag in "ns"))
    return (
        "union",
        tuple(("record", (("k", ("literal", tag)), ("a", sub()))) for tag in "ns"),
    )


def show(value_type):
    kind = value_type[0]
    if kind in ("num", "str", "bool", "nil", "Node", "Chain"):
        return kind
    if kind == "literal":
        return f'"{value_type[1]}"'
    if kind == "list":
        return f"list<{show(value_type[1])}>"
    if kind == "map":
        return f"map<str, {show(value_type[1])}>"
    if kind == "tuple":
        return "[" + ", ".join(map(show, value_type[1])) + "]"
    if kind == "record":
        return "{" + ", ".join(f"{name}: {show(t)}" for name, t in value_type[1]) + "}"
    return "|".join(show(member) for member in value_type[1])


def value(r, value_type):
    """A literal of `value_type`."""
    kind = value_type[0]
    if kind == "Node":
        return r.choice(["{a: 1, b: nil}", "{a: 1, b: {a: 2, b: nil}}"])
    if kind == "Chain":
        return r.choice(['["e"]', '["c", 1, ["e"]]'])
    if kind == "num":
        return r.choice(["0", "1", "2.5"])
    if kind == "str":
        return r.choice(['"n"', '"s"', '"q"'])
    if kind == "bool":
        return r.choice(["true", "false"])
    if kind == "nil":
        return "nil"
    if kind == "literal":
        return f'"{value_type[1]}"'
    if kind == "list":
        return "[" + ", ".join(value(r, value_type[1]) for _ in range(r.randint(1, 3))) + "]"
    if kind == "map":
        names = r.sample("abc", r.randint(1, 3))
        return "{" + ", ".join(f"{name}: {value(r, value_type[1])}" for name in names) + "}"
    if kind == "tuple":
        return "[" + ", ".join(value(r, member) for member in value_type[1]) + "]"
    if kind == "record":
        fields = [f"{name}: {value(r, t)}" for name, t in value_type[1]]
        # A record may have more fields than its type lists.
        spare = [name for name in "abc" if name not in dict(value_type[1])]
        if spare and r.random() < 0.4:
            fields.append(f"{r.choice(spare)}: {value(r, (r.choice(SCALARS),))}")
        return "{" + ", ".join(fields) + "}"
    return value(r, r.choice(value_type[1]))


class Steps:
    def __init__(self, r):
        self.r = r
        self.count = 0

    def name(self):
        self.count += 1
        return f"v{self.count}"

    def step(self, x):
        """One step from `x`: code with `HOLE` for what follows, and the new name."""
        r, y, z = self.r, self.name(), self.name()
        key = r.choice("abck")
        literal = r.choice(["1", '"s"', "true", "[1]", '["s"]', "{a: 1}", "nil"])
        kind = r.choice(
            ["num", "str", "bool", "list<num>", "list<str>", "map<str, num>", "map<str, str>"]
        )
        scalar = r.choice(SCALARS)

        def match(pattern, name=y):
            return (f"match {x} {{ {pattern} => {{ HOLE }}\n _ => nil }}", name)

        def declare(pattern):
            return (f"val {pattern} = {x}\n HOLE", y)

        def bind(expression):
            return (f"val {y} = {expression}\n HOLE", y)

        choices = [
            # Case patterns.
            lambda: match(f"[{y}, ..._]"),
            lambda: match(f"[_, {y}]"),
            lambda: match(f"[{y}]"),
            lambda: match(f"[_, ...{y}]"),
            lambda: match(f"{y} @ [_, _]"),
            lambda: match(f'["n", {y}]'),
            lambda: match(f'["s", {y}]'),
            lambda: match(f'["c", {y}, _]'),
            lambda: match(f'["c", _, {y}]'),
            lambda: match(f'{{k: "n", a: {y}}}'),
            lambda: match(f"{{{key}: {y}}}"),
            lambda: match(f"{{{key}: _, ...{y}}}"),
            lambda: match(f"{{|{key}: {y}|}}"),
            lambda: match(f"{y}: {kind}"),
            lambda: match(f"[{y}: {scalar}, ..._]"),
            lambda: match(f"{{{key}: {y}: {scalar}}}"),
            lambda: match(f"{y} if {y} != nil"),
            lambda: match(f'{y} @ "n"'),
            # Declarations.
            lambda: declare(f"[{y}, ..._]"),
            lambda: declare(f"[_, {y}]"),
            lambda: declare(f"[_, ...{y}]"),
            lambda: declare(f"{{{key}: {y}}}"),
            lambda: declare(f"{{{key}: _, ...{y}}}"),
            lambda: declare(f'{{["{key}"]: {y}}}'),
            # Expressions.
            lambda: bind(f"{x}[0]"),
            lambda: bind(f"{x}[1]"),
            lambda: bind(f'{x}["{key}"]'),
            lambda: bind(f"{x}.{key}"),
            lambda: bind(f"{x}[1:]"),
            lambda: bind(f"{x} + {x}"),
            lambda: bind(f"{x} + {{{key}: {literal}}}"),
            lambda: bind(f"{{{key}: {literal}}} + {x}"),
            lambda: bind(f"{x} + [{literal}]"),
            lambda: bind(f"{x} :+ {literal}"),
            lambda: bind(f"{literal} +: {x}"),
            lambda: bind(f"{x} ?? {literal}"),
            lambda: bind(f"if ({x} == nil) {{ {literal} }} else {{ {x} }}"),
            lambda: bind(f"if ({x} != nil) {{ {x} }} else {{ {literal} }}"),
            lambda: bind(f"if (true) {{ {x} }} else {{ {literal} }}"),
            lambda: bind(f"{x} as {kind}"),
            lambda: bind(f"idf({x})"),
            lambda: bind(f"{x} /> idf()"),
            lambda: bind(f"firstf({x})"),
            lambda: bind(f"pickf({x}, {literal})"),
            lambda: bind(f"[{x}, {literal}]"),
            lambda: bind(f"{{{key}: {x}}}"),
            # Functions, tasks, and mutation.
            lambda: (f"val {z} = [{x}, {literal}]\n val [{y}, _] = {z}\n HOLE", y),
            lambda: (f"val {z} = fn() {{ {x} }}\n val {y} = {z}()\n HOLE", y),
            lambda: (f"val {z} = spawn {{ {x} }}\n val {y} = await({z})\n HOLE", y),
            lambda: (
                f"val {z} = fn() {{ defer onerror(e) {{ {literal} }}\n {x} }}\n"
                f" val {y} = {z}()\n HOLE",
                y,
            ),
            lambda: (f"var {y} = {x}\n HOLE", y),
            lambda: (
                f"var {y} = {x}\n val {z} = fn():nil {{ {y} = {literal}\n nil }}\n"
                f"match {y} {{ m{z}: {kind} => {{ {z}()\n HOLE }}\n _ => nil }}",
                y,
            ),
            lambda: (f"var {y} = {x}\n if ({y} != nil) {{ {y} = {literal}\n HOLE }}", y),
            # Narrowing in place.
            lambda: (f"if ({x} != nil) {{ HOLE }}", x),
            lambda: (f'if ({x}.k == "n") {{ HOLE }}', x),
            lambda: (f'match {x}.k {{ "n" => {{ HOLE }}\n _ => nil }}', x),
            lambda: (f'match {x}[0] {{ "n" => {{ HOLE }}\n _ => nil }}', x),
        ]
        return r.choice(choices)()


class Checker:
    def __init__(self, slug, directory):
        self.slug = slug
        self.directory = directory
        self.environment = dict(os.environ, SLUG_HOME=str(ROOT))

    def execute(self, seed, source):
        """Runs `source`: how it went, and the error it gave."""
        path = self.directory / f"{seed}.slug"
        path.write_text(source)
        try:
            done = subprocess.run(
                [self.slug, path], capture_output=True, text=True, timeout=10,
                env=self.environment, stdin=subprocess.DEVNULL,
            )
        except subprocess.TimeoutExpired:
            return "timeout", ""
        finally:
            path.unlink(missing_ok=True)
        output = done.stderr + done.stdout
        first = next(
            (line for line in output.splitlines() if line.startswith("slug:") or "panicked" in line),
            "",
        )
        if "panicked" in output or done.returncode < 0:
            return "crash", first or f"signal {-done.returncode}"
        if done.returncode == 0:
            return "ok", ""
        if "semantic error" in first or "parse error" in first:
            return "refused", first
        if "runtime error" in first:
            return ("allowed" if ALLOWED.search(first) else "unsound"), first
        return "other", first

    def run(self, seed):
        """One seed's program: how many runs it had, and what failed, if anything."""
        r = random.Random(seed)
        steps = Steps(r)
        value_type = gen_type(r)
        arguments = list(dict.fromkeys(value(r, value_type) for _ in range(4)))

        def whole(code, argument):
            return (
                f"{PRELUDE}val f = fn(p:{show(value_type)}):nil {{\n {code}\n nil }}\n"
                f"val main = fn() {{ f({argument}) }}\n"
            )

        x, code, runs = "p", "HOLE", 0
        wanted, taken = r.randint(1, 4), 0
        for _ in range(60):
            if taken == wanted:
                break
            piece, new = steps.step(x)
            candidate = code.replace("HOLE", piece)
            source = whole(candidate.replace("HOLE", "nil"), arguments[0])
            kind, error = self.execute(seed, source)
            if kind == "refused":
                continue
            runs += 1
            if kind not in ("ok", "allowed"):
                return runs, (kind, error, source)
            x, code, taken = new, candidate, taken + 1
        if not taken:
            return runs, None
        for use in USES:
            for argument in arguments:
                source = whole(code.replace("HOLE", use.replace("X", x)), argument)
                kind, error = self.execute(seed, source)
                if kind == "refused":
                    break
                runs += 1
                if kind not in ("ok", "allowed"):
                    return runs, (kind, error, source)
        return runs, None


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--slug", default=ROOT / "target/release/slug", type=pathlib.Path,
                        help="the slug binary to test (default: target/release/slug)")
    parser.add_argument("--count", default=3000, type=int, help="how many programs")
    parser.add_argument("--start", default=0, type=int, help="the first seed")
    parser.add_argument("--jobs", default=os.cpu_count() or 4, type=int)
    parser.add_argument("--out", type=pathlib.Path,
                        help="where to write failing programs (default: a new temporary directory)")
    options = parser.parse_args()
    if not options.slug.is_file():
        parser.error(f"{options.slug} is not built: run `cargo build --release`, or pass --slug")

    runs, failures = 0, collections.defaultdict(list)
    with tempfile.TemporaryDirectory() as work:
        checker = Checker(options.slug.resolve(), pathlib.Path(work))
        with concurrent.futures.ThreadPoolExecutor(options.jobs) as pool:
            seeds = range(options.start, options.start + options.count)
            for seed, (ran, failure) in zip(seeds, pool.map(checker.run, seeds)):
                runs += ran
                if failure:
                    kind, error, source = failure
                    # Names and numbers vary between failures of one kind.
                    shape = re.sub(r"`[^`]*`|\d+", "_", error)[:90]
                    failures[(kind, shape)].append((len(source), seed, source))

    total = sum(map(len, failures.values()))
    print(f"{options.count} seeds, {runs} program runs, {total} failures")
    if not failures:
        return 0
    out = options.out or pathlib.Path(tempfile.mkdtemp(prefix="fuzz-checker-"))
    out.mkdir(parents=True, exist_ok=True)
    ordered = sorted(failures.items(), key=lambda item: -len(item[1]))
    for (kind, shape), hits in ordered:
        _, seed, source = min(hits)
        path = out / f"{seed}.slug"
        path.write_text(source)
        print(f"{len(hits):5} {kind:8} {shape}\n      {path}")
    return 1


if __name__ == "__main__":
    sys.exit(main())
