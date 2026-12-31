# Changelog

Format based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [semantic versioning](https://semver.org/). Which number goes up is explained in the [development guide](docs/development.md#versions).

## [Unreleased]

## [0.10.0] - 2026-12-31

### Added

- The power chart of a day, in «Consumo», says which appliance caused each rise and the price of each hour. Touching it shows what was on at that moment; below, each use has its time, kWh and cost, and the ones without a name can be answered there. The API has it in `GET /api/energy/power`.

### Changed

- The power chart shows averages instead of loose readings, so a use of a few minutes is no longer missed or taken for a longer one.

### Removed

- Wattmarea no longer reads a Shelly on the home network by itself: [Wattmarea Gateway](https://github.com/OOTTEE/wattmarea-gateway) does, so the server doesn't enter your network or store your devices' passwords. If you used it, those meters stop being read until you move them:
  1. Create a gateway in Ajustes → Gateways and [install it](https://github.com/OOTTEE/wattmarea-gateway/wiki) with your device's address, user and password.
  2. In Ajustes → Medidores, choose Editar → Cambiar de dónde se lee for each one. It keeps its history, and what was used in between is counted once.
  3. Remove `LOCAL_NETWORK` from `.env`: it no longer does anything.

  Updating deletes the stored addresses and passwords. From the API, `POST /api/shelly/local/discover` and the fields `local`, `local_network` and `address` are gone; each meter says in `cloud` whether it is read through the Shelly cloud.

## [0.9.0] - 2026-12-31

### Added

- The web app is also in English, with its dates and amounts. It follows the browser's language; it can be changed when signing in and in Settings → Your account (Ajustes → Tu cuenta), and is remembered in each browser.
- Notifications by email and Telegram, and the bot, are also in English. The language is chosen for each person in Ajustes → Avisos (Settings → Notifications); whoever already received them still gets them in Spanish. Account emails follow the language of the web app.
- The bot has its commands in English too: `/now`, `/today`, `/tomorrow`, `/spending`, `/teach`, `/help` and `/leave`. All of them work in both languages.
- The API answers its messages in English when `Accept-Language` asks for it. Without that header, in Spanish as before.
- The password can be changed in Ajustes → Tu cuenta (Settings → Your account), with the current one. It closes the other sessions and sends an email. The other sessions can also be closed without changing it.
- Each account can test, add or move 20 meters, search the home network 5 times and compare 30 offers every ten minutes. Normal use doesn't reach it.
- The assistant recognizes a desktop computer when it is on for hours, such as while gaming. Mark «Ordenador» in Ajustes → Asistente and it also reviews the last 14 days. It asks before counting it, and it can be assigned to a meter.

### Fixed

- A hob that was turned off while something else was on could be left as used for hours, with far more usage than the real one.

## [0.8.0] - 2026-12-30

### Added

- Regulated prices of 2027 for contracted power, in the simulated bill. The social discount levy for 2027 isn't published yet, so the last one still applies.

### Changed

- The image is published as `stable` and `latest`. **If your `compose.yaml` says `estable`, change it to `stable`:** the old name stays at 0.7.0 and won't be updated.

### Security

- With `http` and a public address, nobody can create an account, even with `REGISTRATION_OPEN=true`: passwords would travel unencrypted. The log explains it. Existing accounts still work, and so does `http` at home: on the machine itself or on a private network.
- With `https`, browsers are told to always use it (HSTS).

## [0.7.0] - 2026-12-30

### Added

- «Gateways», in Ajustes. A [gateway](https://github.com/OOTTEE/wattmarea-gateway) is a program at home that reads the meters on your network and sends the readings, so the devices' passwords stay at home. Create one, add the meters it sends, or change a meter you already have to it without losing its history. Ajustes warns if it stops sending.

## [0.6.0] - 2026-12-30

### Added

- A first-generation Shelly, such as the Shelly EM, can be read on the home network, without the Shelly cloud. With `LOCAL_NETWORK` set and registration closed, Ajustes finds the devices, and a meter that is already added can change without losing its history.
- Several servers can share a database. `ROLE` or `--role` chooses what each one does, and only one at a time runs each group of periodic jobs; if it stops, another takes over. A single server works as before, with nothing to set.

## [0.5.0] - 2026-12-29

### Added

- Tariffs with a fixed price or with three periods, besides the PVPC. They are chosen in Ajustes, with the day they start. Shelly, the price notices and the bot use the price of each account's tariff, and the simulated bill has its lines.
- «Comparar con otra tarifa», in Factura: what a bill would have been with a fixed-price or three-period offer and with the PVPC, for the same usage.

### Changed

- Regulated prices are stored in the database: a new year's prices can be added without updating Wattmarea. Bills don't change.

### Fixed

- An invalid request to the API always answers with an error in Spanish, instead of a technical text in English.

## [0.4.1] - 2026-12-28

### Fixed

- Many simultaneous logins no longer exhaust the server's memory: passwords are checked two at a time.

## [0.4.0] - 2026-12-28

### Added

- Each version is also published as a prebuilt container image, for 64-bit x86 and ARM.
- The fridge appears in «En qué se va» with its estimated usage, without needing another clamp. It is calculated from the rhythm of its motor at night and needs the assistant turned on.

## [0.3.0] - 2026-12-27

### Added

- The home page says whether it's a good time to use power and when the price drops.
- The latest unnamed use can be confirmed with one tap from the home page.

### Changed

- The dashboard is split into three pages: Hoy, Consumo and Aparatos. «Salir» is in Ajustes.
- Consumo: a single period selector for spending and devices, and it opens on the month.
- Aparatos: each clamp contains what is recognized on it, and what uses little is grouped together.
- The home's usage appears below the prices, on the same hours, and has its own color across the web app.
- The tax breakdown opens with «Ver impuestos».
- Ajustes: each meter takes one line; the identifier, the last reading and «Quitar» appear when editing it.

### Fixed

- Accessibility: charts can be read with the keyboard and a screen reader, the price band of each use can be told apart without color, tap targets are larger and each page has its own title.

## [0.2.0] - 2026-12-27

### Added

- The web app, the logs and `wattmarea --version` say which version is running.
- Assistant: «Otro…» in Telegram opens the full list of appliances.
- Assistant: the panel shows how much of the usage has a name and what is left before it is out of testing.

### Changed

- Assistant: an oven with several heating elements is a single use.
- Assistant: answering «Otro» teaches what not to confuse.
- Assistant: when the detector changes, the 14 stored days are reviewed without losing answers.
- Assistant: the panel shows what is waiting for an answer first.

## [0.1.0] - 2026-12-27

First numbered version. It gathers everything before it.

### Added

- Hourly PVPC price, with taxes, an explorer for other days, and notifications by Telegram and email.
- Sending the price to Shelly as a live tariff.
- Usage and cost of the home and of each clamp, history and standby power.
- Simulated PVPC bill and full cost.
- Appliance assistant, in testing.

[Unreleased]: https://github.com/OOTTEE/wattmarea/compare/v0.10.0...HEAD
[0.10.0]: https://github.com/OOTTEE/wattmarea/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/OOTTEE/wattmarea/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/OOTTEE/wattmarea/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/OOTTEE/wattmarea/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/OOTTEE/wattmarea/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/OOTTEE/wattmarea/compare/v0.4.1...v0.5.0
[0.4.1]: https://github.com/OOTTEE/wattmarea/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/OOTTEE/wattmarea/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/OOTTEE/wattmarea/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/OOTTEE/wattmarea/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/OOTTEE/wattmarea/releases/tag/v0.1.0
