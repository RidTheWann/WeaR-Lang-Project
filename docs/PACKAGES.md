# Packages

A package is a folder with a `wear.toml` and at least one `.wr` file. Programs get it from a git repository or from a folder on the same
machine. There is no central list of packages: the address of the repository is the address of the package.

| Command | Result |
|---|---|
| `wear add budi/wear-colors` | use the package in `https://github.com/budi/wear-colors`, newest version |
| `wear add https://host.org/x/y@1.2` | any git address, with a version, tag, branch or commit |
| `wear add ../tools` | use the package in a folder, where it is |
| `wear remove colors` | stop using it |
| `wear install` | get exactly the packages that `wear.lock` describes, for example after `git clone` |
| `wear update` / `wear update colors` | take newer versions of all packages, or of one |
| `wear list` | the packages of this project and where they come from |

The commands work in the folder with the `wear.toml` and in every folder below it. Git must be installed.

## A complete example

A package that others can use. `wear new` makes a program and a package in one:

```sh
wear new wear-colors
cd wear-colors
```

Its `wear.toml` gets the name with which programs will import it, and a description:

```toml
[package]
name = "colors"
version = "0.1.0"
description = "Colored text in the terminal"
license = "MIT"

[dependencies]
```

Rename `main.wr` to `mod.wr`, the file that `import colors` reads, and write the functions:

```python
"""Colored text in the terminal."""

import colors.codes

def red(text: str) -> str:
    return colors.codes.start(31) + text + colors.codes.start(0)
```

`codes.wr` next to it is `colors.codes`:

```python
def start(code: int) -> str:
    return f"\033[{code}m"
```

A test in `tests/test_red.wr`, run with `wear run tests/test_red.wr`, imports the package by its own name as every other program does:

```python
from colors import red

assert red("x") == "\033[31mx\033[0m"
```

Publishing means pushing a tag:

```sh
git init && git add -A && git commit -m "Colors"
git tag v0.1.0
git remote add origin https://github.com/budi/wear-colors
git push origin HEAD v0.1.0
```

And a program that uses it:

```sh
wear new hello
cd hello
wear add budi/wear-colors
```

```python
import colors

print(colors.red("Hello"))
```

`wear run` compiles the package together with the program, for every target: `wear build main.wr --target web` puts it into the page.

## What belongs where

```
hello/
    wear.toml       what the program needs; `wear add` and `wear remove` change it, you may too
    wear.lock       what was chosen: the commit and the SHA-256 of the contents; written by wear
    main.wr
    wear_modules/   the installed packages; belongs to wear, not under version control
        colors/
```

Keep `wear.toml` and `wear.lock` under version control. After `git clone`, `wear install` restores `wear_modules`. Changes that are made in
`wear_modules` are lost with the next `wear install`; to change a package, get its repository and use `path`.

## `wear.toml`

```toml
[package]
name = "hello"              # small letters a-z, digits, _; not the name of a standard module
version = "0.1.0"           # three numbers
description = "Says hello"
license = "MIT"

[dependencies]
colors = { git = "https://github.com/budi/wear-colors", version = "0.1.0" }
charts = { git = "https://github.com/budi/charts", tag = "v2.0.0" }
draw = { git = "git@github.com:budi/draw.git", branch = "main" }
maths = { git = "https://host.org/maths", rev = "3f2a9c1d5e" }
tools = { path = "../tools" }
```

The file is written in a part of [TOML](https://toml.io): tables, texts in quotes, whole numbers, `true`, `false`, lists and `{ }` tables. `name` in
`[package]` is required for packages only. Other keys in `[package]` and other tables are left to other tools. Behind `git` stands one of

* `version`: the newest compatible version, see below. `wear add` writes this when the repository has tags for versions.
* `tag`: exactly this tag. A newer compatible version is taken only if another package needs it.
* `branch`: the newest commit of the branch at the time of `wear add` or `wear update`. Without all four it is the main branch.
* `rev`: exactly this commit.

`wear add address@x` finds out what `x` is: a number is a `version`, so `@1.2.0` gives the newest version compatible with it; anything else is the name of a tag, a
branch or a commit, so `@v1.2.0` gives exactly that tag.

The dependencies of the packages are installed too. A package from git can only need packages from git, not folders.

## Versions

A version is a tag `v1.2.3` or `1.2.3`; other tags say nothing about versions. The rules are those of [semantic versioning](https://semver.org):
the first number that is not 0 changes when programs have to be changed.

| `version =` | accepted |
|---|---|
| `"1.2.3"` | 1.2.3 and newer, below 2.0.0 |
| `"1.2"`, `"1"` | from 1.2.0, or from 1.0.0, below 2.0.0 |
| `"0.2.3"` | 0.2.3 and newer, below 0.3.0 |
| `"0.0.3"` | only 0.0.3 |

Test versions such as `2.0.0-beta.1` are taken only if they are asked for: `version = "2.0.0-beta.1"`.

A program contains every package once. If several packages need `colors`, wear takes the version in `wear.lock` if it fits all of them, otherwise the
newest that does. If there is none, nothing is changed and the message says who needs what:

```
error: the packages need different versions of `colors` that do not go together
help: menu 1.0.0 needs 1.2
help: charts 2.0.0 needs 2.0
help: a `branch`, `rev` or `path` for `colors` in the wear.toml of the project decides for all of them
```

The last line is the way out: what the `wear.toml` of the project itself says with `path`, `branch` or `rev` is taken without asking the packages. An address there
also replaces another address for the same name, for example by your own copy of a repository; with `version` or `tag` its versions must still fit all packages.

Rarely, packages ask for each other's versions in a circle: a version of one needs a version of the other that no longer needs the first. This is an error, too, and a
`rev` for one of them ends it.

`wear install` never looks for newer versions of what `wear.lock` has. It only adds what is new in `wear.toml` and removes what is gone.

## Imports

`import colors` reads `mod.wr` in the folder of the package, or `main.wr` if there is no `mod.wr`. `import colors.codes` reads `codes.wr` or `codes/mod.wr`; as in Python it reads the
package itself first, so that `colors.red()` works as well. All forms of `import` work, in every file of the project. A name is looked for

1. next to the importing file, in the folder of the main file, and in the folder of the `wear.toml`,
2. in the standard library,
3. among the packages; the project's own name is one of them.

So a file of your own hides a package of the same name, and a package never hides a standard module: `wear add` refuses one that is called `json`. A package sees its own files, the
standard library and the packages, but no file of the program that uses it. Warnings about the code of installed packages are not shown.

`export def` in a package is for a library that is built from the package itself. A program that uses the package does not pass it on: it exports a function of its own that calls
the one of the package. The option `--lang` is for the files of the program, too; a package in another language than English and Indonesian begins each file with a line like
`#lang es`.

## Folders

A package with `path` is not copied. Changes in the folder are used at once, which is the way to work on a program and its packages at the same time:

```sh
git clone https://github.com/budi/wear-colors
cd hello
wear add ../wear-colors      # use the clone
wear add budi/wear-colors    # back to the released version
```

## Safety

* Installing and removing never run code of a package. Of course its code runs when your program calls it, and when it is imported, with all rights of your program: use packages you trust.
* The files are read out of git's storage and written by wear. Hooks, filters and submodules of the repository have no effect, and programs are not marked as executable.
* Every file stays inside the folder of the package, on every system: names with `..`, absolute paths, names that Windows cannot have (`aux`, `a:b`, `what?`), names that differ only in
  small and capital letters, and links are errors.
* `wear_modules` must be a folder, not a link: what is replaced there is deleted, and a project from somebody else could otherwise lead that to your files.
* Only `https`, `http`, `ssh`, `git` and `file` addresses are given to git. Addresses with a password are refused, because `wear.toml` is not the place for it: use the
  credential store of git or `ssh`.
* `wear install` compares the contents with the SHA-256 in `wear.lock`. It is the hash of the list that `sha256sum` prints for all files of the package, sorted by name
  (`git ls-files | LC_ALL=C sort | xargs sha256sum | sha256sum`).
* Packages are put together in a temporary folder and appear in one step. An installation that fails or is stopped leaves no half package, and running it again completes it.
