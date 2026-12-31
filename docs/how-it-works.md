# How Wattmarea works

The details of the calculations, the data that is stored and how to extend it. To install and configure it, see the [Wiki](https://github.com/OOTTEE/wattmarea/wiki).

## Price and cost

- The PVPC comes from ESIOS (Red Eléctrica), with apiDatos as a fallback for mainland Spain. Tomorrow's prices are fetched from 20:15, Madrid time. Past days are downloaded the first time they are opened and stay in the database. Before 1 June 2021 the PVPC was a different tariff and isn't shown.
- Final price = PVPC × (1 + electricity tax) × (1 + VAT). The percentages are edited in Ajustes and also apply to past prices, even if they were different then.
- Usage comes from the difference in the meter counter every 5 minutes. Gaps of more than 15 minutes are spread over the hours and marked as estimated.
- The bands split the distance between the day's lowest and highest price into three equal parts. If every hour costs the same, they are all "medium".
- The PVPC already includes the energy tolls and charges. It doesn't include contracted power, the social discount levy or the meter rental: «Coste completo» adds them.

## Tariffs

Each account has its tariff in `tariffs`, with the moment it starts. Without one, it is on the PVPC. `hour_price`, a function in the database, gives the price of each hour, and every cost is calculated with it:

| Tariff | Price of an hour |
|---|---|
| PVPC | The one Red Eléctrica publishes |
| Fixed | Always the same |
| Three periods | Peak, mid-peak or off-peak, according to the toll ESIOS publishes for that hour. It already accounts for weekends, national holidays, and Ceuta and Melilla |

- **Changing the tariff** applies from the chosen day. If it is in the past, the days closed since then are calculated again; the earlier ones don't change.
- **Without tolls the period isn't known.** The fallback source doesn't publish them: with three periods, that usage is left without a price, the screen says so and the day isn't closed. ESIOS is asked again every 10 minutes.
- **With a fixed price** there are no cheap or expensive hours: no bands and no advice.
- **Tomorrow's prices** are only sent if they change during the day: never with a fixed price, nor on a weekend or holiday with three periods.

## Simulated bill

`src/bill/mod.rs` calculates the lines of a 2.0TD bill and rounds each one to the cent. On the PVPC they are the same as on the real one:

| Line | Calculation |
|---|---|
| Contracted power | kW × €/kW per year × days ÷ days in the year, for peak and off-peak. On the PVPC, also the retail margin |
| Energy, PVPC | kWh × PVPC of each hour. Tolls and charges are split out to show them, not added |
| Energy, fixed price | kWh × the contract's price, on one line |
| Energy, three periods | kWh × the contract's price, on one line for each period |
| Social discount levy and meter | €/day × days |
| Electricity tax | On contracted power, energy and the social discount levy |
| VAT | On all of the above and the meter |

- **Peak, mid-peak and off-peak** come from the toll ESIOS publishes for each hour (`prices.toll_mwh`), which already accounts for holidays and zones. The fallback source doesn't split it: those kWh go entirely into the energy cost.
- **Regulated prices** are in the `regulated_prices` table, per country and with the date they apply from. Each year's prices must be [added](development.md#regulated-prices) when they come out in the BOE, Spain's official gazette; until then the latest ones are used and the screen says so. Each account can set its own.
- **Outside the PVPC** the contract's prices are taken to include the tolls and the retailer's margin. Its price for power is set in Factura; without it, the regulated one is used and the screen says so.
- **A new tariff** halfway through the period has its own lines, from its day on.
- **Period:** it runs from one meter closing to the next. With the last day of a real bill, the others are counted in months; without it, they are calendar months.
- **Changes in contract or taxes** are stored with their date (`bill_terms`, `tax_rates`) and don't alter earlier bills. The taxes are those of the last day of the period.
- **Hours without readings:** before the first reading or after the last one, your average usage at that hour is used, with its real price. It needs one day of readings.
- **Forecast:** for the hours to come, that same usage and the average energy price at that hour since 14 days before the period. With a fixed price or three periods, the price of the tariff. It doesn't know about future holidays.
- **Comparing tariffs:** the same period and usage are calculated again with the offer, and with the PVPC if the account isn't on it. The contracted power, the social discount levy, the meter and the taxes are the account's; the prices for power are the offer's or, without them, the regulated ones. It only counts until today, without the forecast, so it doesn't depend on prices nobody knows yet. Nothing is stored.
- **Full cost:** adds the fixed part of each day with readings to the day, month and year totals. It isn't split by hour or appliance, because turning them off doesn't reduce it.
- **It doesn't calculate** the social discount, solar surplus or the minimum tax.

## Sending to Shelly and readings

- The price of the account's tariff is sent in €/kWh when the hour changes. Shelly accepts one update per minute at most; the last attempt is stored in the database so that this holds after a restart too.
- Clamps are read every 5 minutes, from the Shelly cloud or on the home network. Every clamp adds to the total, except excluded ones, whose usage is subtracted from «Resto de la casa». Changing this counts from that moment and doesn't alter the history.
- On the home network, a first-generation Shelly answers over HTTP. The server only connects to `LOCAL_NETWORK`, on port 80, and asks for `/shelly` and `/status`. Devices are searched address by address, because mDNS announcements don't reach inside a container.
- Every local reading checks the device's MAC: if the router gives its address to another Shelly, the reading is an error and isn't counted.
- Changing a meter's source keeps the meter. Both sources return the same accumulated counter, so what was used in between is counted once.

## Readings from a gateway

A gateway is a program at home that reads the meters, whatever their brand, and sends the readings to `POST /api/ingest`. The server never connects to the home. The program for a home is [Wattmarea Gateway](https://github.com/OOTTEE/wattmarea-gateway). Gateways are created and revoked in Ajustes, where a meter can also be added from one or change to it. Ajustes warns when a gateway, or one of its meters, has sent nothing for 15 minutes.

- **Token:** one per gateway, sent as `Authorization: Bearer`. It is shown once, only its hash is stored, and it can't read anything. Revoking it takes effect at once; its meters keep their history and can change to another source.
- **A batch** has up to 200 readings and 32 KB. Each reading has the device, the channel, when it was measured, the power and the accumulated counter. Up to 60 batches a minute; then the answer is 429.
- **Sending again is safe:** usage comes from the counter and only moves forward in time, so a repeated or late reading adds nothing. If some are lost, the next one recovers the usage.
- **Rejected readings:** more than 2 minutes in the future, older than 7 days, or from before the meter was added. The answer says how many and the rest are stored. If a value makes no sense, the whole batch is refused.
- **What is stored:** the first reading of every 5 minutes in `energy_samples`. With the assistant turned on, the power too, at least 5 seconds apart, in `power_fine`.
- **New devices** don't become meters by themselves. The last reading of those it has sent is kept for 7 days, up to 50 channels, so that the user can choose.
- **Several clamps that add to the total** must carry the same time when they are read at once, and come from the same source: the home's power is only added up between readings of the same moment.

## Several servers

One server does everything, and that is enough for a home. Several can share a database and split the work, with `--role` or the `ROLE` variable:

| Role | Does |
|---|---|
| `all` (default) | Everything |
| `api` | The web app and the API, without periodic jobs |
| `ingestor` | Prices, readings, sending the price to Shelly, closing days and cleanup |
| `nilm` | The appliance assistant |
| `notify` | Notices, their delivery and the Telegram bot |

- **One server per group:** `ingestor`, `nilm` and `notify` each have a lock in PostgreSQL (`pg_try_advisory_lock`). Only the server that holds it runs those jobs. The others try every 5 seconds, so any role can have a spare.
- **Taking over:** the lock belongs to a connection. If the server closes, PostgreSQL frees it at once; if it vanishes from the network, after about 25 seconds.
- **Losing the lock:** the server checks its connection every 5 seconds. If there is no answer in 5 more, it stops those jobs and waits for its turn again. If PostgreSQL closes the connection itself, two servers can overlap during those seconds. Notices and prices to Shelly are reserved in the database before they are sent, so they aren't repeated.
- **Direct connection:** the lock doesn't work through a pooler in transaction mode, such as PgBouncer's.
- **Limits:** versions before this one ignore the lock. And it only joins servers that share a database: two with different ones and the same configuration still clash on Telegram and on Shelly's limits. Attempts to log in and the turns to ask Shelly are counted by each server on its own: see [Extending it](#extending-it).
- All of them need the same `APP_SECRET`, and at least one server must run each group.

## Plans

Each account has a plan, in the `plans` table: how often its meters are read, how long the fast readings are kept and how many meters it can have. Every account starts with `default`. There is no screen or payment: a plan is added, and assigned in `users.plan`, in the database.

| Column | What it sets | `default` | Allowed |
|---|---|---|---|
| `poll_minutes` | Minutes between readings | 5 | 5 or 10 |
| `fast_seconds` | Seconds between the assistant's readings | 10 | 10 to 30 |
| `fast_days` | Days the assistant's readings are kept | 14 | 2 to 90 |
| `max_meters` | Meters in use | 10 | 1 to 10 |

- The limits come from the calculations: usage read more than 15 minutes apart counts as estimated, and the assistant is tuned with readings every 10 seconds, so slower ones recognize less.
- Usage and costs are never deleted, whatever the plan.
- With fewer meters allowed than the account has, those it has are still read; it can't add more.
- A gateway sets its own pace. The number of meters and the days apply to it too.
- A reading that fails is tried again after 5 minutes, also with a slower plan.

## What the log tells

Lines carry fields that can be filtered. They never include keys or readings.

| Message | Fields |
|---|---|
| `meters read`, every 5 minutes | `sources`, `meters`, `failed`, `elapsed_ms` |
| `fast readings done`, with `RUST_LOG=wattmarea=debug` | `sources`, `failed`, `elapsed_ms` |
| `notices delivered`, when there were any | `sent`, `not_sent`, `waiting` in the queue, most `attempts` of those waiting |
| Warnings about an outside service | `source`: `shelly_cloud`, `shelly_local`, `shelly_tariff`, `telegram`, `email` or the price source; `error` |

## The advice in Hoy

It looks for the next hours in the cheap band that cost at least 10% less than now. If there are none left today, it looks at tomorrow as soon as prices are out.

## When devices are used

The timeline in «Aparatos» has one row per excluded clamp and covers from 24 hours to 1 year.

- "In use" is an average of more than 10 W between two readings, every 5 minutes. A very short use takes up the whole interval.
- The color and height are the price band of each hour: cheap, medium or expensive.
- Up to 1 week, the intervals are the measured ones. At 1 month each mark groups 1 hour; at 3 months, 6 hours; and at 6 months and 1 year, one day. It takes the color of the band where most was used.
- Gaps of more than 15 minutes without readings are left blank.
- Devices averaging less than 60 W in use, or 0.1 kWh each time, such as lights, share a row that can be expanded.

## What was on in the power chart

«Potencia y aparatos», in the day view of «Consumo», shares out the home's power minute by minute.

- Each minute is the average of the fast readings, one every 10 seconds. On days when they are no longer kept, or without the assistant, it is the average between two readings of the counter, every 5 minutes: short peaks look lower.
- A clamp's power belongs to the use the assistant sees in it. If there are two at once, it is shared by the power expected of each one; if there is none, it takes the clamp's name.
- In the rest of the home each use takes the power the assistant gave it, never more than what is left after the clamps. What nobody explains, the fridge included, is «Resto de la casa»: together they always add up to the total.
- Doubtful uses are drawn too: the likely ones lighter and between question marks, and the unknown ones hatched. They can be answered there. «En qué se va» still counts only the confirmed or sure ones, and only their moments of high power, so its figures can be somewhat lower.
- Uses that don't reach 200 W, such as lights, stay in grey so as not to fill the chart with names. They appear when touching it and in its table.
- The price of each hour is the one the account paid, with or without taxes as chosen above.

## Standby power

- Each day's value is the 5th percentile of the home's power. Only finished days with more than 20 hours of readings count.
- The median of the last 7 days is shown. The cost uses the average price of the last 30 days, not weighted by hour, because it is constant usage.
- Whoever receives the spending report is alerted if 3 days in a row exceed the norm by more than 25% and 10 W; once every 14 days at most.
- If the home exports to the grid it isn't calculated: the clamp no longer measures all the usage.
- It barely includes the fridge: the lowest moments of the day coincide with its motor being off.

## Appliance assistant

Off by default, and in testing until it is right often enough in each home. It recognizes appliances by the shape of their consumption: it finds switch-ons, groups them into uses, compares them with what is usual for each appliance and learns from your answers. The full algorithm is in [Appliance detection](appliance-detection.md).

- It reads the power every 10 seconds (`power_fine`) and keeps it for 14 days, about 15 MB per meter; the [plan](#plans) can change both. If Shelly fails or rate-limits, it waits longer each time, up to 10 minutes.
- On the home's total it doesn't see anything using less than 300 W, except the [fridge](appliance-detection.md#the-fridge), which is estimated separately. On an appliance clamp, from 50 W for 10 minutes.
- What is confirmed, or recognized with 85% or more, appears as estimated in «En qué se va» and «Cuándo se usan».

## History

| Table | Contents | Approximate size per home and year |
|---|---|---|
| `energy_samples` | Power and counter every 5 minutes | 11 MB |
| `energy_hourly` | kWh per hour, with its zone and taxes | 1 MB |
| `energy_daily` | Total of each closed day, with the cost already fixed | less than 0.1 MB |
| `fridge_days` | Average fridge power estimated each night | less than 0.1 MB |
| `device_hourly` | kWh per hour of each clamp excluded from the total | 1 MB |

None of this is deleted by itself; `fridge_days` is deleted with the assistant's data. If you change or disconnect the meter, its readings are kept.

The charts in notifications use Liberation Sans (SIL OFL license, in `assets/fonts`).

## Extending it

- **Canary Islands:** how ESIOS applies local time is still to be confirmed; that is why it isn't offered as a zone.
- **Another country:** implement `PriceProvider` (`src/prices/mod.rs`) and add its zone to `ZONES`.
- **Another source of readings:** implement `EnergySource` (`src/sources/mod.rs`), add it to the list in `AppState::new` and its kind to the `sources` table, in a migration. `server` and `auth_key_enc` keep its address and its key; the key is always encrypted. The two Shelly ones, in `src/shelly/sources.rs`, are the example. The jobs don't change: they store what any source reads. If the server can't reach the device, a gateway can send its readings instead.
- **Limits shared by several servers:** implement `RateLimiter` (`src/ratelimit.rs`) for attempts and `Turns` (`src/shelly/turns.rs`) for Shelly's request per second, with PostgreSQL or Redis behind. Today both are in memory. Keys can be secrets: store their hash.
- **Another channel:** implement `Notifier` (`src/notify/mod.rs`) and add the type to the `notification_channels` table.
