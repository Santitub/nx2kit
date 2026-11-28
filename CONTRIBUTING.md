# Contributing to nx2kit

This document describes how to report problems, how to prepare a change
and what the project will not accept. Read it before opening a pull
request.

## Reporting bugs

Open an issue with:

- the exact command you ran;
- the full output, including the error;
- the game, its version and title ID;
- the operating system and the nx2kit version (`nx2 --version`).

Do not attach game files, extracted assets, packages or keys, even small
ones. If a bug only shows up with a particular file, give its path inside
the game's romfs and the version it comes from.

## Security issues

nx2kit reads files from untrusted sources (mods, downloaded packages,
glTF models). A file that makes it write outside its output folder, run
out of memory, overflow the stack or crash is a security issue.

Report these privately through GitHub's "Report a vulnerability" form on
the repository, not in a public issue. Include a minimal file or a script
that builds one.

## Before starting a change

For anything larger than a small fix, such as a new format, a new command
or a change to an existing command's output, open an issue first and
describe what you intend to do. This avoids duplicated work and changes
that cannot be merged.

## Development setup

You need a stable Rust toolchain, version 1.87 or later. The randomizer
also needs Python 3.10 or later.

```sh
git clone https://github.com/Santitub/nx2kit.git
cd nx2kit
cargo build --release
```

## Required checks

Every pull request must pass the same checks CI runs on Linux, Windows
and macOS:

```sh
cargo fmt --all --check
cargo clippy --release --workspace --all-targets -- -D warnings
cargo test --release --workspace
```

`cargo test --workspace` in debug mode must pass too. Do not silence a
Clippy warning with `#[allow]` unless the code is right as written, and
add a comment saying why.

## Code guidelines

### General

- Code, comments, command-line text, error messages and documentation are
  written in English.
- Follow the style of the surrounding code. `rustfmt` decides formatting.
- Comments explain why the code does something, or what a format field
  means. Do not restate what the code already says.
- Keep dependencies to a minimum. A new crate needs a reason in the pull
  request description, a license compatible with GPL-3.0-or-later and
  active maintenance.
- Each format lives in its own module in `crates/nx2-formats`. Commands
  in `crates/nx2-cli` should stay thin and call into the library crates.

### Reading untrusted input

Every parser must treat its input as hostile. In particular:

- Input data must never cause a panic. Return an error instead of
  calling `unwrap`, `expect` or indexing without a bounds check. A
  `unwrap` is acceptable only when the invariant comes from the program
  itself, not from the file.
- Do not size an allocation from a count or length read from a header
  without first checking it against the size of the data that is
  actually there.
- Recursive parsers need a depth limit (the BYML and YAML readers use
  256). Formats where entries can point at shared data need a total
  budget, so that a small file cannot expand into a huge output.
- Paths built from names inside a file must stay inside the output
  folder. Use `nx2_core::nup::safe_name` for single names and
  `nx2_formats::unpack::safe_rel_path` for relative paths. Never join
  such a name to a path without one of them.

Arithmetic on values from a file must use checked or saturating
operations when it can overflow.

### Tests

- Every bug fix comes with a test that fails without the fix.
- Every new format or command comes with tests.
- Tests must not need game data. Build fixtures in the test itself; see
  the synthetic package builder in `nx2-core`, and the SARC builder and
  BYML writer in `nx2-formats`. Tests that only make sense with real files
  are marked `#[ignore]` and read their path from an environment
  variable.
- Changes to a writer (BYML, SARC, BFRES, BWAV and others) must say in
  the pull request how the output was checked: a byte-for-byte round trip
  over the game's files, a comparison with the previous version, or a
  test in game.

## Commit messages

### Format

```
<area>: <summary>

<body>

<trailers>
```

- **Area** is optional. Use the command, format or crate the change
  belongs to, in lower case: `import`, `pack`, `cloth`, `byml`,
  `nx2-gui`, `randomizer`. Leave it out for changes that span the
  project. Without an area, start the summary with a capital letter.
- **Summary** is in the imperative mood ("Add", "Fix", "Write", not
  "Added" or "Fixes"), at most 72 characters, with no full stop at the
  end. It says what the change does, not which files it touches.
- **Body** is separated from the summary by a blank line and wrapped at
  72 columns. It explains what was wrong or missing and why the change
  takes this approach. Mention behaviour that changes for users and how
  the change was verified. Leave the body out only for trivial commits.
- **Trailers** go at the end, one per line: `Fixes: #123`,
  `Co-authored-by: Name <email>`.

### Examples

```
bwav: reject channels larger than the file

A channel header declares its sample count, and the decoder reserved
and zero-filled that many samples before reading any data. A 200-byte
file could ask for several gigabytes. Channels that declare more data
than the file holds are now an error.

Every BWAV in the game still decodes to the same WAV.
```

```
Harden readers against crafted packages and files
```

```
pack: write event flows from JSON
```

### Rules

- One logical change per commit. Formatting, renames and moved code go
  in their own commits, separate from changes in behaviour.
- Every commit must build and pass the tests on its own.
- Do not mix unrelated fixes in one commit to save time.
- Rebase on the current `main` before asking for review. Pull requests
  must not contain merge commits.
- Fix-up commits ("fix typo", "address review") are squashed into the
  commit they fix before merging.

## Pull requests

- Keep a pull request to one topic. Several independent fixes go in
  several pull requests.
- The title follows the commit summary rules.
- The description says what the change does, why, and how it was tested.
  Link the issue it addresses.
- Update `README.md`, `README_ES.md` and `docs/reference.md` when a
  command, option or output changes. Keep the English and Spanish READMEs
  in step.
- Be ready to rework the change after review. A pull request with no
  reply to review comments for 30 days may be closed.

## What will not be accepted

Pull requests and issues that contain any of the following will be
closed, and the content removed from the history where possible:

- Game files or anything taken from them: packages, romfs files,
  extracted textures, models, audio, text, executables, or hashes and
  tables copied from them in bulk.
- Encryption keys, title keys, firmware files, or instructions or code
  for obtaining them.
- Code copied or decompiled from Nintendo software or SDKs, or from
  leaked material. Format support must come from clean-room analysis of
  the data.
- Code from other projects under a license that is not compatible with
  GPL-3.0-or-later, or without clear attribution where the license
  requires it.
- Links to pirated games or to sites that distribute them.
- Features for bypassing copy protection, enabling online cheating, or
  getting access to paid content you do not own.
- Compiled binaries, generated files that can be rebuilt from the
  sources, and files over 2 MiB, unless agreed in an issue first.
- Network access, telemetry or automatic updates added to existing
  commands. A command that downloads something must say so in its help
  text and only do it when asked.
- Mass reformatting or rewrites of code that are unrelated to the change
  being made.

## License

nx2kit is licensed under the GNU General Public License, version 3 or
later. By submitting a contribution you confirm that you wrote it or have
the right to submit it, and that it may be distributed under that
license.
