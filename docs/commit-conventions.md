# Commit conventions

Commit messages are linted by [`cargo-commitlint`](https://crates.io/crates/cargo-commitlint)
using the repository's `commitlint.toml`. Generic one-liners are refused; a scope is
mandatory.

## Setup (once per clone)

`cargo-commitlint` is a CLI tool (binary-only, so it is not a Rust dev-dependency).
Install it once and let it write the `commit-msg` hook:

```sh
cargo install cargo-commitlint --version 2.1.0
cargo commitlint install --force
```

That writes `.git/hooks/commit-msg`, which validates every `git commit` against
`commitlint.toml`. Set `COMMITLINT_SKIP=1` to bypass it for a single commit.

## Required format

```
<type>(<scope>): <imperative description, at least 10 characters>
```

Allowed types: `feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`,
`ci`, `chore`, `revert`.

Allowed scopes (defined in `commitlint.toml`): `auth`, `api`, `db`, `neon`, `mcp`,
`jobs`, `brands`, `media`, `email`, `compose`, `docs`, `hooks`, `render`, `templates`,
`deps`, `frontend-wiring`. Add new scopes to `commitlint.toml` when needed.

Examples:

```
feat(brands): sync zernio profiles into brands
fix(db): use direct endpoint for sqlx migrations
refactor(mcp): split tool catalog from executor
docs(neon): document pooled vs direct connections
chore(hooks): enforce structured commit subjects
```

## Refused examples

```
update
wip
fixes
feat: stuff                  (missing scope)
feat(api): fixed bug         (too short)
feat(api): Add thing.        (wrong case / trailing full stop)
feat(ui): change button      (unknown scope)
```

Merge and `Revert "..."` subjects are ignored by the built-in rules.

## Check manually

```sh
cargo commitlint check --message "feat(db): add global profile uniqueness"
echo "feat(db): add global profile uniqueness" | cargo commitlint check
cargo commitlint check --last
cargo commitlint print-config
```
