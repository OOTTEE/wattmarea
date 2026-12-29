# Developing Wattmarea

To use it without touching the code, see the [Wiki](https://github.com/OOTTEE/wattmarea/wiki).

## Start

You need Rust 1.94 or later, Node 24, [Podman](https://podman.io/docs/installation) with `podman compose`, and `openssl`. Tested on Linux.

```sh
git clone https://github.com/OOTTEE/wattmarea.git
cd wattmarea
./start.sh
```

It creates `.env`, brings up the database, builds the web app and starts the server at http://localhost:8090. Emails never leave your machine: they are at http://localhost:8025. Ctrl+C stops the server; `podman compose stop` stops the rest.

To build and try the container image, without `./start.sh` running:

```sh
[ -f .env ] || (umask 077 && sed "s/^APP_SECRET=.*/APP_SECRET=$(openssl rand -hex 32)/; s/localhost:1025/mail:1025/" .env.example > .env)
podman compose --profile app up -d --build
```

The `.env` variables are in the [Wiki](https://github.com/OOTTEE/wattmarea/wiki/Variables).

## Check

`./check.sh` runs every check, the same ones GitHub runs on each change. `./check.sh quick` doesn't use the database. The project's rules, for people and agents, are in [AGENTS.md](../AGENTS.md).

On each change, GitHub also looks for known vulnerabilities in the dependencies, with `cargo audit` and `npm audit`. Dependabot proposes updates every week.

`./check-shelly.sh` checks a Shelly key without storing it.

## Propose a change

Each change goes in its own branch and enters `main` through a pull request, merged with squash: one change, one commit. The template asks what was checked and whether the README or the Wiki need updating. Agents follow the steps in [AGENTS.md](../AGENTS.md#workflow-for-a-task).

## Versions

Wattmarea uses [semantic versioning](https://semver.org/): `MAJOR.MINOR.PATCH`. What changed in each one is in [CHANGELOG.md](../CHANGELOG.md).

| Goes up | When | When updating |
|---|---|---|
| Patch | A bug is fixed | Restart |
| Minor | There is something new or a calculation changes, and everything from before still works | Restart |
| Major | Something must be done by hand: an `.env` variable removed or changed, another PostgreSQL version, a feature withdrawn | Read CHANGELOG.md first |

Until 1.0.0, anything that needs manual work raises the minor number and is announced in CHANGELOG.md. Migrations apply themselves and can't be undone.

To create a version from `main`: `./release.sh patch`, `minor` or `major`. It checks the project and creates the commit and the tag, without pushing them. When the tag is pushed, GitHub publishes the image to `ghcr.io/oottee/wattmarea`:

- `X.Y.Z` and `stable`: for 64-bit x86 and ARM; the one for your machine is downloaded. `estable` is the old name of `stable` and is still updated.
- `X.Y.Z-amd64` and `X.Y.Z-arm64`: for a single architecture.
