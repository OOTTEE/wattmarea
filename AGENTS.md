# Wattmarea: guide for agents

A Rust service with PostgreSQL and a TypeScript web app. It reads the PVPC price, sends it to Shelly, measures the home's usage, and notifies by Telegram and email. `README.md` presents the product; installing and configuring are in the GitHub Wiki; developing and creating versions, in `docs/development.md`; the calculations and their reasons, in `docs/how-it-works.md`; appliance recognition, in `docs/appliance-detection.md`.

## Commands

| To | Command |
|---|---|
| Check while you work | `./check.sh quick` (no database) |
| Check before calling something done | `./check.sh` |
| Run one test | `DATABASE_URL=postgres://wattmarea:wattmarea@localhost:5433/postgres cargo test --test app <name>` |
| Create a version | `./release.sh patch\|minor\|major`, only if asked; it pushes nothing |
| Format | `cargo fmt` |
| Start everything | `./start.sh` (web on :8090, emails on :8025) |

`check.sh` covers formatting, clippy, tests, web types, migrations and secrets. It only shows the output of what fails. It doesn't touch `web/dist` or the application's database.

The web app has no automated tests: a visual change is checked in the browser, on desktop, mobile (360 px) and dark mode.

## Workflow for a task

Every task that changes the repository follows these steps, in this order:

1. **Claim.** If there is a task board, find the task or create it, claim it and move it to in progress. One agent per task.
2. **Understand.** Read the affected code and its tests. Reproduce a bug before fixing it.
3. **Agree.** Propose a plan and wait if it changes the data schema, security, a money calculation, a dependency, or what the user sees beyond what was asked. Do everything else directly.
4. **Branch.** From an up-to-date `origin/main`: `task-N-summary`, or `change-summary` if it has no number. One task, one branch. If there are unsaved changes that aren't yours, stop and ask.
5. **Build.** The smallest change that solves it, with a test that fails without it.
6. **Check.** `./check.sh`. After 3 failed attempts at the same error, stop and explain what you tried and what the options are. Don't disable tests or warnings to make it pass.
7. **Review.** Read your diff as if someone else wrote it: edge cases, another account's data, leftover code.
8. **Document.** With the diff in front of you, go through the table below. Write down the decision about the README and the Wiki even if it is "not needed", always with the reason.
9. **Deliver.** Ask permission once for the commit, the push and the pull request, and fill in its template. Move the task to review. Merging, always with squash, and closing the task are up to the maintainer.
10. **Report.** What changes, what you checked, what you didn't, and what you decided about the README and the Wiki.

Done means: `./check.sh` passes, visual changes have been looked at, and the README, the Wiki and `docs/` reflect the change or it is written down why they don't need to.

### Which document to check

| If this changes | Check |
|---|---|
| What the product does, a screen in the screenshots, or the architecture | `README.md` and its images in `docs/` |
| Installing, updating, backups, ports or `compose.yaml` | Wiki: Install, Update-and-backups, Publish-on-the-internet |
| A variable in `src/config.rs` or `.env.example` | Wiki: Variables |
| Shelly, notifications, the bill or the assistant, as users see them | Wiki: Connect-Shelly, Notifications, Bill-and-assistant |
| An error the user can see or fix | Wiki: Troubleshooting |
| A calculation or its reason | `docs/how-it-works.md`, `docs/appliance-detection.md` |
| Commands, checks, versions or how to add regulated prices | `docs/development.md` |
| Something Wattmarea users will notice | `CHANGELOG.md`, under "Unreleased" |
| A path in the map, a rule or this workflow | `AGENTS.md` |

- `README.md` has no installation or configuration instructions: they go in the Wiki.
- The Wiki is another repository, `wattmarea.wiki.git`: its change isn't part of the pull request. Read the published page before deciding.
- The Wiki describes the published version. If the change isn't out yet, leave the proposed text in the pull request and publish it when the version comes out, also with permission.

## Ask permission before

- Committing, pushing, opening or merging a pull request, or creating a version tag.
- Publishing to the Wiki.
- Writing to the `wattmarea` database on port 5433: it may hold real data. Use another database for testing.
- Stopping a server or container you didn't start, or deleting data or volumes.
- Using real Shelly, Telegram or email credentials.

Don't run two servers with the same configuration: they clash on Telegram and on Shelly's limits.

## Map

| Path | Contents |
|---|---|
| `src/main.rs`, `lib.rs`, `config.rs` | Startup, `AppState` and environment variables |
| `src/account.rs`, `meters.rs` | The account with its zone and taxes; what a meter reads, whichever source it comes from |
| `src/api/` | HTTP routes in `mod.rs`; one file per area. `openapi.rs` generates `docs/openapi.json` from them |
| `src/jobs/` | Periodic jobs, in the groups a server's role chooses: `ingestor` (prices, readings, sending to Shelly, cleanup), `nilm` (assistant) and `notify` (notices and bot). `mod.rs` has the roles and the lock that lets one server run each group |
| `src/ratelimit.rs` | Attempt limits, behind an interface; in memory for now |
| `src/lang.rs` | Language the API answers in, and the English of its messages |
| `src/schema.rs` | Fixed lists of texts the API describes, such as the appliances |
| `src/prices/` | Zones, day bounds, `PriceProvider` and PVPC |
| `src/bill/` | Simulated bill; regulated prices are in the `regulated_prices` table |
| `src/tariff/` | What each account pays: PVPC, fixed price or periods. The price of an hour comes from `hour_price`, in the database |
| `src/sources/` | `EnergySource`, the interface of whatever the meters are read from, and the list of kinds the jobs use. `push.rs` sorts what a gateway sends to `POST /api/ingest` |
| `src/shelly/` | Shelly cloud client; `sources.rs` offers it as a source of readings; `local.rs` reads on the home network, only inside `LOCAL_NETWORK`; `turns.rs` spaces the requests. Each meter's origin and its key are in the `sources` table; `shelly_accounts` is only for sending the price |
| `src/energy/`, `usage/`, `standby/` | Usage and cost, when each appliance is used and what was on in each minute (`usage/power.rs`), standby power |
| `src/assistant/` | `detect` finds uses, `classify` names them, `known` allocates them, `fridge` estimates the fridge, `long` finds a computer that is on for hours, `estimates` gives the usage of each one; `run` coordinates the passes |
| `src/notify/`, `src/bot.rs` | Messages, PNG chart, email and Telegram; bot commands |
| `migrations/` | Schema; applied at startup |
| `.github/workflows/` | `check` on every push to `main` and pull request, including known vulnerabilities in dependencies; `publish` builds the image for x86 and ARM when a tag is pushed, then creates the GitHub release from `CHANGELOG.md` |
| `.github/pull_request_template.md` | What each pull request tells, with the decision about the README and the Wiki |
| `tests/app.rs` | Integration, with a real PostgreSQL and simulated services |
| `web/src/` | React without a chart library; `api.gen.ts` has the response types, generated from `docs/openapi.json` by `web/openapi/`; `api.ts` calls the server and `ui.tsx` has the shared pieces; `i18n.ts` chooses the language and `en.ts` has the English |

## Rules that are never broken

- **Migrations:** never change a published one, not even a comment: sqlx compares its checksum. Add `migrations/000N_name.sql`.
- **Money:** prices, taxes and costs in `Decimal`. The history keeps the zone and taxes that applied at the time.
- **Price of an hour:** always from `hour_price` (SQL), never by reading `prices` in a cost query: that is only the market, not what the account pays.
- **PVPC:** it already includes the energy tolls and charges; don't add them again. Each year's regulated prices are a new row in `regulated_prices`, in a migration, without changing the earlier ones.
- **Version:** it is only written in `Cargo.toml` and `release.sh` changes it. Every change that Wattmarea users will notice adds a line under "Unreleased" in `CHANGELOG.md`. Which number goes up is in `docs/development.md`.
- **Image tags:** `stable` and `latest` are the same image. Don't remove either: existing installations follow them.
- **Assistant:** if you change how it detects or classifies, raise `VERSION` in `src/assistant/mod.rs`.
- **Time:** UTC in the database and the account's zone for days, with `day_bounds`. Some days have 23 or 25 hours.
- **Accounts:** every query for user data filters by `user_id`. A new route is also tested with another account.
- **Secrets:** the Shelly key and address are stored encrypted. They don't appear in responses, errors or logs.
- **Shelly:** one tariff per minute at most, also after a restart. If it fails or rate-limits, wait longer each time.
- **Calculations apart from the database:** in `assistant`, `bill`, `energy`, `prices`, `sources`, `standby`, `tariff` and `usage`, all the SQL is in `store.rs`; the other files take data and return data. `check.sh` checks it.
- **SQL:** fixed text with `$1` parameters; never build it from data.
- **Errors:** `AppError::bad` for what the user reads; internal details go to the log and the web app gets a generic message. The framework's own errors go through `error::uniform`.
- **Tests:** they don't call real services. Shelly and Telegram are simulated with `wiremock`; price responses are in `tests/fixtures/`.
- **GitHub Actions:** GitHub runners only, never our own. Actions pinned to a commit and no application keys.
- **Public repository:** no personal data, real readings or a home's schedule in code, tests, screenshots or commits.

## Style

- English everywhere in the repository and the Wiki: code, comments, logs, documents, commits and pull requests. What the user sees is written in Spanish; quote those texts as they appear.
- Every text of the web app goes through `t("…")`, with its English in `web/src/en.ts`; every message of the API has its English in `src/lang.rs`; emails and Telegram use `say!`, with both languages together. `check.sh` fails if one is missing.
- Short sentences, no jargon.
- Comments explain why, not what the code already says.
- Use what is there before adding a dependency or an abstraction.
- In charts, color is never the only cue: there is text or a table. Blue, yellow and red are price bands; usage is purple (`--series`).

If you find a rule the code doesn't show, add it here in one line. If something in this guide is no longer true, fix it.
