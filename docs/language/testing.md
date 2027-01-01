# Testing a Program

Test a program's logic in Slug, in one process: put the logic in a module,
import that module from a test program, and run many assertions in one
`slug` run. Each test then costs a function call rather than a process, and
one run reports every failing test.

## `slug test`

Tag ordinary zero-argument test functions with `@test` and input/result
examples with `@testWith([arguments...], expected, ...)`. An example's
arguments are data the checker does not type, so a function whose parameters
include one of a function, sink, source, or task type is tested with `@test`
instead, calling it with typed arguments. Then run, from anywhere in the
project:

```sh
slug test
```

It finds the tagged functions in every module under `src/` and `tests/`,
exported or not, with no list to keep. It also runs the `slug` blocks in the
project's Markdown, so an example in the documentation is a test;
[documentation snippets](#documentation-snippets) says how to mark those that
are not whole programs. It continues after failures and prints
separate pass, failure, and unexpected-error counts; each example counts as a
test. Discovery and tag errors are reported without counting as executed
tests, and a project with no tests fails. [`slug test`](../reference/cli.md#testing)
describes its options and exit statuses.

A failed assertion or an unexpected error is followed by where it was raised
and the calls that led there, leaving out those inside `slug.test` and the
runner. A wrong `@testWith` result or a returned `false` threw nothing, so it
names the line of the function:

```text
ERROR checks.crashes: test threw
  error:     {"type": "out_of_bounds", "msg": "list index is out of bounds", "data": nil}
  at tests/checks.slug:3:37 in deep
  at tests/checks.slug:14:5 in crashes
FAIL app.logic.twice, example 1: wrong result
  arguments: [2]
  expected:  4
  actual:    3
  at src/app/logic.slug:8
```

The tests run in one process and share module state; nothing resets it between
them, so a filtered test may behave differently from the same test in a full
run. A module's top-level code runs when its tests are loaded.

A program can also call the runner itself, `slug.test.runner`, with its own
list of modules; [the builtins reference](../reference/builtins.md)
describes it. The manual patterns below explain how assertions and custom
runners work.

## Documentation snippets

The blocks checked are every `slug` block in a project's `README.md`, `docs/`
and `website/content/`, or a clutch's `README.md` and `docs/`, after the tests.
`slug-lang/` and hidden directories are left out. A word after `slug` on the
fence changes what is done:

| Fence | `slug test` does |
|---|---|
| `slug` or `slug run` | runs the block as a program |
| `slug check` | compiles and type-checks it, without running it |
| `slug ignore` | nothing |
| `slug compile_fail` | passes if compiling is refused |
| `slug throws` | passes if it compiles and then fails |
| `slug from=path` | looks for the block's lines in that file |

`compile_fail` and `throws` may name text that the error must hold, as in
`slug compile_fail="not found"`. Without it any error passes.

Each block is a whole program; blocks share nothing. It imports as a file in
its page's folder would: the project's modules and its dependencies, `slug-core`
among them only when the project declares it. It runs with no arguments or
input, in an empty temporary directory, for at most 30 seconds. It runs with
your authority, so mark `check` a block that reaches the network, starts
another program, or opens a window.

`from=` takes a path from the project's root. Lines are compared without their
indentation and must be found whole, one after another. A line holding only
`// ...` marks a gap, and a first line naming the file, `// path`, is left for
the reader:

````markdown
```slug from=src/boss.slug
// src/boss.slug
val hit = fn(boss, damage) {
// ...
}
```
````

With `from=` alone nothing is run. Add a mode to do both, as in
`slug from=examples/bad.slug throws`; a block with a gap takes no mode.

`slug test page.md` checks one page, `--filter` picks by `page.md:line`, and a
module given as the target checks no pages.

## Keep the logic in a module

The entry program handles only input and output: options, files, the
display. Everything a test wants to check lives in a module beside it, with
the state it works on passed in or kept there, and exported:

```slug
// robot.slug: the program's logic. main.slug, the entry program, imports it.
val { reduce } = import("slug.std")

export val newGame = fn():map { {x: 0, y: 0, moves: 0, log: []} }

// A game restored from a snapshot is just the snapshot's map.
export val load = fn(snapshot:map):map { snapshot }

export val command = fn(game:map, key:str):map {
    val step = match key {
        "l" => [1, 0]
        "h" => [-1, 0]
        "j" => [0, 1]
        "k" => [0, -1]
        _ => nil
    }
    if (step == nil) {
        game
    } else {
        val x = game.x + step[0]
        val y = game.y + step[1]
        if (x < 0 || x > 4 || y < 0 || y > 4) {
            game + {log: ["Bump!"]}
        } else {
            game + {x: x, y: y, moves: game.moves + 1, log: []}
        }
    }
}

export val commands = fn(game:map, keys:list):map {
    reduce(keys, game, fn(g, key) { command(g, key) })
}
```

## Write the tests as a program

`slug.test` (see [its source](../../clutch/slug-core.clutch/modules/test.slug)) has `assertEqual`,
`assertTrue`, `assertThrows`, and the rest; a failed assertion throws an
error holding the expected and actual values. A test program imports the
module, builds the states it needs (a new game, or a snapshot parsed from
JSON, as a saved game would be read), and runs each test in turn:

```slug
// tests.slug: run with `slug tests.slug`.
val test = import("slug.test")
val json = import("slug.fmt.json")
val robot = import("robot")

val corner = robot.load(json.parse("{\"x\": 4, \"y\": 4, \"moves\": 8, \"log\": []}"))

val tests = [
    ["a new game starts at the origin", fn() {
        val game = robot.newGame()
        test.assertEqual([game.x, game.y, game.moves], [0, 0, 0])
    }],
    ["moves change the position and count", fn() {
        val game = robot.commands(robot.newGame(), ["l", "l", "j"])
        test.assertEqual([game.x, game.y, game.moves], [2, 1, 3])
    }],
    ["walls stop the robot", fn() {
        val game = robot.command(corner, "l")
        test.assertEqual(game.x, 4)
        test.assertEqual(game.moves, 8, "a bump is not a move")
        test.assertEqual(game.log, ["Bump!"])
    }],
]

// Runs every test, even after one fails, and prints each failure with its
// message and values. A test that crashed, rather than failing an
// assertion, is run once more at the end without catching its error, so slug
// reports where it happened. Any failure makes the run exit with status 1.
val main = fn() {
    val run = fn(i:num, failed:num, crashed:num) {
        if (i == len(tests)) {
            [failed, crashed]
        } else {
            val name = tests[i][0]
            val failure = test.runTest(tests[i][1])
            if (failure == nil) {
                recur(i + 1, failed, crashed)
            } else {
                val msg = failure.msg
                println("FAIL $name: $msg")
                if (failure.error == nil) {
                    val expected = failure.expected
                    val actual = failure.actual
                    println("  expected: $expected")
                    println("  actual:   $actual")
                }
                val first = if (crashed < 0 && failure.error != nil) { i } else { crashed }
                recur(i + 1, failed + 1, first)
            }
        }
    }
    val [failed, crashed] = run(0, 0, -1)
    val count = len(tests)
    if (crashed >= 0) {
        val name = tests[crashed][0]
        println("running `$name` again for its full error:")
        tests[crashed][1]()
    }
    if (failed > 0) {
        test.fail("$failed of $count tests failed")
    }
    println("all $count tests passed")
}
```

Every failure is listed in one run, so you can fix several at once:

```text
FAIL moves change the position and count: values differ
  expected: [2, 1, 4]
  actual:   [2, 1, 3]
FAIL walls stop the robot: a bump is not a move
  expected: 9
  actual:   8
slug: runtime error: uncaught throw: {"type": "test.failure", "msg": "2 of 3 tests failed", ...}
```

A test that crashes, here with an index past the end of a list, is listed
too, then run again, so slug reports the line that failed and the calls that
led to it, from the test down:

```text
FAIL moves change the position and count: threw out_of_bounds: list index is out of bounds
FAIL walls stop the robot: threw out_of_bounds: list index is out of bounds
running `moves change the position and count` again for its full error:
slug: runtime error: list index is out of bounds
    --> robot.slug:20:30
  > 20 |         val x = game.x + step[2]
  ...
  in <fn #4> at tests.slug:14:25
```

Fix them and run `slug tests.slug` again; add a test for each rule as you
write it.

## Tests in a project

In a [project](configuration.md#project-root), the logic lives in `src/` and
the test programs in `tests/`. A test program imports the modules it tests
from `src/` by name, and helpers beside it in `tests/` by the usual
importer-relative rule:

```text
robot/
  project.toml
  src/robot.slug        the logic: `import("robot")`
  src/main.slug         the entry program
  tests/moves.slug      `slug test` runs its tagged functions
```

Modules in `src/` cannot import tests, since `tests/` is outside the module
root. A module name may not be used by both `src/` and `tests/` when the one in
`src/` has tests.

## Checking the whole program

Test the entry program itself with a few end-to-end runs: run it as the
user would, then read what it wrote. When a script in another language runs
`slug` for you, have it print the program's stdout and stderr whenever the
run fails, since slug's diagnostic is on stderr; otherwise a failure shows
only an exit status.

Installed clutches tag functions the same way and run them with
`slug test ./name.clutch`; see `slug.test`'s source,
`clutch/slug-core.clutch/modules/test.slug`.
