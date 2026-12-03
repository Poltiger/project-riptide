# Contributing to Project Riptide

Thanks for helping. Project Riptide is a compatibility layer: it contains only its own code and needs your own legally obtained copy of the title to do anything. The rules below keep it that way. Pull requests and issues that break them are closed, and their content may be deleted.

## What must never be in the repository, a pull request or an issue

- **Anything from the title or its platform**: executables, data files, shaders, pipeline or shader caches, extracted or decoded assets, save games, memory dumps, screenshots or videos of its content.
- **Third-party binaries**: NVIDIA, AMD or Microsoft DLLs (DLSS, Streamline, FSR, Agility SDK…), frame-generation mods and other redistributables. Users install these themselves.
- **The BCPack tables** (`bcpack-tables.bin`) or any other file without a public source.
- **Names**: do not name the title, its publisher, its story, places or characters in code, comments, commit messages, branch names, pull requests or issues. Say "the title". Describe faults technically (what is drawn wrong, when it stutters, the error text).
- **Where to get things**: no download sites, release groups, keys or links to copies of the title or its files.
- **Personal data**: no personal folders, user names or e-mail addresses. In logs, replace the folder of your copy with `<game>` and your Windows user folder with `<user>`.

The CI rejects pull requests that add binary or large files (`cargo xtask policy`) or the title's names. Run `cargo xtask install-hooks` once so your commits are checked locally too.

## Code

- Code you did not write must come under a GPL-3.0-compatible licence, keep its notices, and be credited in the pull request (and in `THIRD_PARTY_NOTICES.md` when it is a separate component).
- Reverse-engineering notes describe behaviour (what a register, call or format does), not copied code from the title or from proprietary SDKs.
- Before opening a pull request, these must pass, as in the CI:

  ```
  cargo clippy --workspace --all-targets --locked -- -D warnings
  cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
  cargo test --workspace --locked
  ```

- Say what you measured and on which hardware when a change is about speed or the picture.

## Licence

By contributing you agree that your contribution is licensed under the GNU General Public License v3.0, as the rest of the project (see `LICENSE`).
