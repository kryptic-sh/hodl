# The release jobs on the shared actions are unverified

2026-12-13

The Alpine job (`alpine`), the release notes (`github-release`), `aur-bin` and
`brew-tap` call `kryptic-sh/actions`, pinned by commit to `v0.9.0`. `alpine`,
`aur-bin` and `brew-tap` take the package's description, license, homepage and
binaries from the `hodl` crate's `Cargo.toml` (`cargo metadata`), and `alpine`
and `aur-bin` its maintainer (the first of `authors`) too. Those three also run
the binary for the completions and man pages they install. On a tag, the `build`
matrix's archives go to `github-release` as artifacts.

The `preflight` job, the `needs` and `if` gating, the `release` environment, the
SSH keys and the first real push through `aur-bin` and `brew-tap` have only been
checked by dry runs and static checks. The `v0.8.0` tag run (51398459429) is the
first to exercise them and had not finished when this was written.

To do: check that run by hand: the `.apk` is on the release, the notes are the
changelog section, and the AUR and tap pushes ran in the `release` environment.
`release-verify`, planned in kryptic-sh/actions, is not built.
