# Developing Wattmarea

To use it without touching the code, see the [Wiki](https://github.com/OOTTEE/wattmarea/wiki).

## Start

You need Rust 1.94 or later, Node 24, [Docker](https://docs.docker.com/engine/install/) with Compose, and `openssl`. Tested on Linux.

```sh
git clone https://github.com/OOTTEE/wattmarea.git
cd wattmarea
./start.sh
```

It creates `.env`, brings up the database, builds the web app and starts the server at http://localhost:8090. Emails never leave your machine: they are at http://localhost:8025. Ctrl+C stops the server; `docker compose stop` stops the rest.

To build and try the container image, without `./start.sh` running:

```sh
[ -f .env ] || (umask 077 && sed "s/^APP_SECRET=.*/APP_SECRET=$(openssl rand -hex 32)/; s/localhost:1025/mail:1025/" .env.example > .env)
docker compose --profile app up -d --build
```

The `.env` variables are in the [Wiki](https://github.com/OOTTEE/wattmarea/wiki/Variables).

## Check

`./check.sh` runs every check, the same ones GitHub runs on each change. `./check.sh quick` doesn't use the database. The project's rules, for people and agents, are in [AGENTS.md](../AGENTS.md).

On each change, GitHub also looks for known vulnerabilities in the dependencies, with `cargo audit` and `npm audit`. Dependabot proposes updates every week.

`./check-shelly.sh` checks a Shelly key without storing it.

## API

[`openapi.json`](openapi.json) describes every route of the API: what it takes, what it returns, whether it needs a session and its errors. It is generated from the code and the server doesn't publish it. The web app's types, in `web/src/api.gen.ts`, come from that file. After changing a route, update both, or `./check.sh` will fail:

```sh
UPDATE_OPENAPI=1 cargo test --lib openapi
npm --prefix web/openapi ci        # only the first time
npm --prefix web/openapi run generate
```

`web/openapi` only has the generator, which still needs TypeScript 5; the web app uses a later one. The integration tests compare every response with the description.

## Languages

Texts are written in Spanish where they are used, and that text is the key of its translation:

- **Web app:** `t("Faltan {0} días", n)`. The English is in `web/src/en.ts`; without it, the web app doesn't compile. Use whole sentences: the order of the words changes between languages.
- **API messages:** the code writes them in Spanish and `src/lang.rs` translates them on the way out, following `Accept-Language`. A test fails if one is missing.
- **Emails and Telegram:** `say!(lang, "Hoy", "Today")`, with both texts together; without one of them the server doesn't compile. Notifications and the bot use the language chosen for each person (`notification_channels.language`); account emails, the one of the request.

To add a language: another file like `en.ts` and its entry in `web/src/i18n.ts`, another column in `src/lang.rs`, another text in each `say!` and its code in the check of `notification_channels.language`.

## Propose a change

Each change goes in its own branch and enters `main` through a pull request, merged with squash: one change, one commit. The template asks what was checked and whether the README or the Wiki need updating. Agents follow the steps in [AGENTS.md](../AGENTS.md#workflow-for-a-task).

## Regulated prices

They change every year, and sometimes halfway through. When the BOE publishes them, add a migration with a new row; never change the earlier ones, because past bills use them:

```sql
-- Made-up values: use the ones from the BOE, before taxes.
INSERT INTO regulated_prices
    (country, valid_from, peak_kw_year, valley_kw_year, margin_kw_year, social_day, meter_day, source)
VALUES ('ES', '2030-01-01', 30, 1, 3, 0.02, 0.03, 'BOE-A-...')
ON CONFLICT (country, valid_from) DO UPDATE SET
    peak_kw_year = excluded.peak_kw_year, valley_kw_year = excluded.valley_kw_year,
    margin_kw_year = excluded.margin_kw_year, social_day = excluded.social_day,
    meter_day = excluded.meter_day, source = excluded.source;
```

The tolls are in a CNMC resolution; the charges and the social discount, in ministry orders. The same statement works directly on an installation's database, without waiting for a version or restarting. That is why the migration needs `ON CONFLICT`: the row may already be there.

## Versions

Wattmarea uses [semantic versioning](https://semver.org/): `MAJOR.MINOR.PATCH`. What changed in each one is in [CHANGELOG.md](../CHANGELOG.md).

| Goes up | When | When updating |
|---|---|---|
| Patch | A bug is fixed | Restart |
| Minor | There is something new or a calculation changes, and everything from before still works | Restart |
| Major | Something must be done by hand: an `.env` variable removed or changed, another PostgreSQL version, a feature withdrawn | Read CHANGELOG.md first |

Until 1.0.0, anything that needs manual work raises the minor number and is announced in CHANGELOG.md. Migrations apply themselves and can't be undone.

To create a version from `main`: `./release.sh patch`, `minor` or `major`. It checks the project and creates the commit and the tag, without pushing them. When the tag is pushed, GitHub publishes the image to `ghcr.io/oottee/wattmarea`:

- `X.Y.Z`, `stable` and `latest`: for 64-bit x86 and ARM; the one for your machine is downloaded. `stable` and `latest` are the same, the last version. `estable`, their old name, stays at 0.7.0.
- `X.Y.Z-amd64` and `X.Y.Z-arm64`: for a single architecture.

Once the image is out, it creates the [GitHub release](https://github.com/OOTTEE/wattmarea/releases) with what `CHANGELOG.md` says about that version.
