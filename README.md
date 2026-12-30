# Wattmarea

[![Check](https://github.com/OOTTEE/wattmarea/actions/workflows/check.yml/badge.svg)](https://github.com/OOTTEE/wattmarea/actions/workflows/check.yml)

**What electricity costs right now, how much your home uses, and on what.**

On Spain's regulated tariff (PVPC), the price of electricity changes every hour: running the washing machine at 14:00 or at 21:00 does not cost the same. But the bill arrives a month later and doesn't say where the money went.

Wattmarea combines the price of each hour with what your [Shelly](https://www.shelly.com) measures. It tells you whether it's worth waiting, how much you have spent so far and which appliances use the most. It runs on your own machine and your data stays there.

![Whether now is a good time to use power, the price of each hour, and the home's usage below](docs/price.png)

## What you can do

- **Decide at a glance.** Whether now is a good time and, if not, when the price drops.
- **Know what you really spend.** Today, this month and past years, at each hour's price, plus a simulation of your next bill and of what it would be with another offer.
- **See where it goes.** The usage of each appliance, and whether you run it in the expensive hours.
- **Uncover standby power.** What the home uses when nothing is in use, with an alert if it rises.
- **Stay informed without opening the web app.** Every night, tomorrow's prices and yesterday's spending, by Telegram or email.
- **Recognize appliances without more meters.** An assistant, still in testing, tells a washing machine, dryer or oven apart by the shape of its consumption.

![Where the usage goes and when each appliance is used](docs/devices.png)

*Screenshots show the usage of a made-up home. The web app is in Spanish and English; emails and Telegram, in Spanish for now.*

## Try it

You need a home in mainland Spain, the Balearic Islands, Ceuta or Melilla, on the **PVPC** or with a **fixed-price** or **three-period** contract, and a 64-bit x86 or ARM machine that is always on. To measure usage, you need a **Shelly EM or Pro EM**; without one, prices and price notifications still work.

It installs with containers, with nothing to compile: **[installation guide](https://github.com/OOTTEE/wattmarea/wiki/Install)**.

## How it's built

```mermaid
flowchart LR
    ree[ESIOS<br>hourly prices] --> app
    shelly[Shelly, cloud or home network<br>usage] <--> app
    app[Server<br>Rust] <--> db[(PostgreSQL)]
    app <--> web[Web<br>React and TypeScript]
    app <--> tg[Telegram]
    app --> mail[Email]
```

- **A single service.** The API and the periodic jobs live in one Rust program, with PostgreSQL as its only dependency. If needed, several servers can [split the work](docs/how-it-works.md#several-servers).
- **Exact money.** Costs are computed in decimal, not floating point, and the history keeps the taxes that applied at the time.
- **Recognition without external AI.** The [algorithm](docs/appliance-detection.md) runs locally, can be explained and learns from your answers.
- **Privacy.** Shelly keys are stored encrypted and tied to their account.
- **Tests against a real database.** They run on GitHub with every change, and each version is published as an image for x86 and ARM.

## Documentation

| If you want to | See |
|---|---|
| Install, configure, update or fix a problem | [Wiki](https://github.com/OOTTEE/wattmarea/wiki) |
| Know how each figure is calculated | [How it works](docs/how-it-works.md) |
| Understand how appliances are recognized | [Appliance detection](docs/appliance-detection.md) |
| Change the code or create a version | [Development](docs/development.md) |
| See what has changed | [Changelog](CHANGELOG.md) |

## Limits

The bill is a simulation: your meter and the official one don't measure exactly the same. It doesn't calculate the social discount or solar surplus. The Canary Islands and contracts indexed to the wholesale market are not available. Prices come from [ESIOS](https://www.esios.ree.es/es/pvpc), by Red Eléctrica. Wattmarea is not affiliated with Shelly or Red Eléctrica.

## License

[MIT Non-Commercial (MITNC)](LICENSE): you can use, change and share Wattmarea for free, but not sell it or use it commercially without permission. The Liberation Sans font has [its own license](assets/fonts/LICENSE).
