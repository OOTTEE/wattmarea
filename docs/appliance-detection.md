# How appliances are identified

Wattmarea only sees one thing: how many watts go through each clamp every 10 seconds. From that it tries to work out which appliance was turned on. This document explains how it does it, why, and when it gets it wrong.

It uses no neural networks or external services. It is rules and simple statistics that run on your server and can be explained step by step.

## The idea in one minute

Each appliance leaves a shape in the power chart:

| Appliance | Its shape |
|---|---|
| Washing machine | Heats for about 15 minutes at 2,000 W, and then the drum keeps moving the power up and down until the spin |
| Dishwasher | Two similar heating phases, far apart, and almost nothing in between |
| Heat pump dryer | An hour at about 400–500 W, a few final minutes at about 100 W and occasional tumbles |
| Oven | High power; if it lasts, regular pulses from the thermostat |
| Hob | Many irregular changes, sometimes with several rings at once |
| Microwave | A short pulse at just over 1,000 W |
| Desktop computer | Hours at about 300 W more than before |

The program looks for those shapes in five steps:

```mermaid
flowchart LR
  A[Readings<br>every 10 s] --> B[Separate<br>places]
  B --> C[Find<br>stretches]
  C --> D[Form<br>uses]
  D --> E[Compare with<br>each appliance]
  E --> F[Confidence]
  F --> G[Ask<br>or assign]
  G -. your answer .-> E
```

It repeats every 5 minutes over the last 24 hours. That is why a use can change while it is running: with more readings it is better understood. When a new version changes the algorithm, it reviews the 14 stored days once and keeps your answers.

## 1. Separate places

The fewer appliances compete, the easier it is to be right. These are analyzed separately:

- **The home's total**, minus what other clamps already measure.
- **Each clamp with several appliances.** Only the ones you marked on it compete, and those are no longer looked for in the total.

A clamp with a single appliance doesn't need to guess anything.

## 2. Find stretches

A stretch is a period with something on. It is found by pairing rises and drops (Hart's method, the classic one for a single meter):

```
W
3100 |          ┌─────┐            rises 2,000  → A starts
2100 |    ┌─────┘     │            rises 1,000  → B starts
1100 |    │           └─────┐      drops 2,000  → A ends
 100 |────┘                 └────  drops 1,000  → B ends
```

- Only steps of **300 W or more** count. Below that there are lights, small motors and the fridge.
- Each drop is paired with the most similar rise, with a 20% margin (100 W minimum).
- If it drops without turning off, as when turning down a ring, the stretch continues with what is left. If what is left lasts much longer and uses almost the same, they were two appliances on at once.
- With more than 2 minutes without readings the use is marked as incomplete; with more than 15, it is closed.

**Low-power appliances.** A heat pump dryer may not produce a 300 W step. On appliance clamps, any usage over 50 W for 10 minutes in a row is also looked for. This isn't done on the home's total: it would be confused with everything.

**A desktop computer.** On the home's total it goes up little by little to a few hundred watts, so it has no 300 W step. What gives it away is how long it lasts. It is only looked for if it is marked in Ajustes, because other things have the same shape:

- The power is looked at in blocks of 5 minutes, with a low value that skips the pulses of a hob or a kettle.
- It starts when the level rises 150 to 600 W above the usual one of the previous 3 hours, and ends when it stays below half of that for 15 minutes.
- It counts if it lasts between 90 minutes and 16 hours, with a typical rise of up to 500 W. A meal or a wash of up to an hour in the middle doesn't split it.
- Its power is what it adds to the average of before and after, and has to be at least 180 W.

A stretch can't use more than the whole home: if that lasts for 10 minutes, it was turned off without its drop being seen.

## 3. Form uses

An appliance turns on and off many times in a single use. Its stretches must be joined without mixing different appliances:

| Case | Rule |
|---|---|
| Thermostat pulses | A pause of up to 10 minutes and similar power (up to 40% apart) |
| The two heating phases of a dishwasher | A pause of up to 2 h 30 min, almost equal power (15%) and more than 4 minutes each |
| Two dryer or washing machine loads in a row | Two stretches of more than 20 minutes, with a pause of more than 3, are two uses |
| A meal or an oven | They have several heating elements: parts that overlap or are less than 10 minutes apart are a single use |
| An oven element that looks like a microwave on its own | It belongs to the oven if it falls within its use and pulses several times or changes just when the oven does |

Then it looks at the end, because high consumption isn't the whole use:

- **Washing machine.** After heating, the motor's oscillation is followed. The drum turns, stops and reverses, so the power goes up and down several times every 5 minutes. The use ends at the drop after the spin, or when the motor has been still for 5 minutes.
- **Dryer.** It ends by cooling the clothes: 4 to 20 minutes at less than 40% of its power. That ending counts in favor of "dryer" and confirms it has finished.
- **Tumbles.** Afterwards, many dryers turn the drum for a moment now and then so that the clothes don't crease. They neither extend the use nor count as another, whether they are pulses every minute or last a minute every 10 or 15.

## 4. Compare with each appliance

Each use is summed up in five numbers, its **features**:

| Feature | What it tells apart |
|---|---|
| Average power while on | Microwave (1,200 W) from washing machine (2,000 W) |
| Minutes consuming | Microwave from oven |
| Minutes from start to end | Washing machine from dishwasher, which waits between heating phases |
| Number of heating phases | Oven and hob, with many pulses, from washing machine |
| Oscillation afterwards, in W per minute | Washing machine, because of its motor, from almost everything else |

Each appliance has a usual value and a margin for each feature. The washing machine, for example: 2,050 W, with a margin of ×1.2. The dryer and the oven have two profiles, and the best fit counts: heating element or heat pump, and long oven use or brief heating.

What is measured is **how many margins the use is from the usual value**, in proportion: 5 to 10 minutes is the same distance as 50 to 100.

### Example

A use at 2,000 W for 16 minutes, with a single heating phase and a lot of oscillation afterwards (300 W per minute):

| Feature | Distance to washing machine | Distance to dishwasher |
|---|---|---|
| Power | 0.1 | 0.1 |
| Minutes consuming | 0.1 | 0.0 |
| Minutes from start to end | 0.3 | 2.6 |
| Heating phases | 0.9 | 1.7 |
| Oscillation | 1.0 | **4.2** |
| **Sum of squares** | **1.8** | **27.8** |

They consume almost the same, but the motor decides it: the washing machine wins by a wide margin.

### The calculation

For each appliance the five features `i` are added up, where `z` is the distance in the table and `s` the margin (logarithm):

```
score = 0.7 × Σ −½ · (z² + ln s²)
probability = e^score ÷ sum of e^score over all candidates
```

- It is a simple Bayesian classifier: it treats each feature separately.
- The 0.7 corrects for the features being alike. Without it, it would seem more certain than it is.
- **"Unknown" always competes**, with very wide margins. If nothing fits well, it wins and no answer is forced.

## 5. Confidence

The percentage isn't just the result of the calculation. It is capped by what you have already confirmed for that appliance:

| Confirmed examples | Maximum |
|---|---|
| None | 60% |
| 1 or 2 | 80% |
| 3 or more | 95% |

What is cut goes to "unknown". With missing readings, the maximum drops another 20%.

| Confidence | What it does |
|---|---|
| 85% or more | Assigns it on its own. One in ten may still be asked about, to uncover confident mistakes |
| 50 to 84% | "Likely". It doesn't count towards any appliance until you confirm it |
| Less than 50% | "Unidentified" |

It is an indicative confidence: it hasn't yet been verified that an 80% is right 8 times out of 10. That takes many more answers.

## How it learns

When you answer what it was, the features of that use are stored as an example.

- The usual value of each appliance becomes an average of the starting one, which weighs as much as 2 examples, and yours. With 5 answers yours already dominate.
- The margin adjusts too: if your washing machine always does the same, it narrows.
- The 20 most recent examples are used, so a new appliance replaces the old one.
- **«Otro» (other) teaches what not to confuse:** whatever looks more like that use than like your examples of other appliances tends towards "unknown".
- Uses with missing readings don't serve as examples.

**The best way to teach it** is `/perfilar` in Telegram: you choose the appliance, turn it on, and the next use is kept as an example. Avoid turning on anything else powerful at the same time. The computer isn't there: it is on for hours, and whatever is used meanwhile would be taken for it. It learns from your answers.

## When it asks

It waits for the use to finish, and for how long depends on what it looks like:

| Looks like | Waits, since it stopped consuming |
|---|---|
| A dryer that has already cooled | 5 minutes |
| A washing machine with its motor stopped | 10 minutes |
| Half a dishwasher cycle | 2 h 30 min, in case it heats again |
| Anything else | 20 minutes |

It only asks the chosen person, about uses of more than 100 Wh, up to 3 times a day, from 9:00 to 22:00, starting with what used the most.

In Telegram it offers the three most likely appliances; «Otro…» opens the full list.

## The fridge

It uses too little for all of the above, but at night its rhythm shows: its motor starts and stops all night long with similar power and timing. `src/assistant/fridge.rs` estimates it like this:

1. It looks at the readings from 0:00 to 8:00 and finds steps of 20 to 200 W that hold for at least 90 seconds.
2. It forms cycles of start, stop and start: 5 to 120 minutes running and 5 to 90 stopped. It discards those with another step in the middle, gaps without readings, or another recognized appliance at the same time.
3. It takes 3 similar cycles, and they must be the majority. Otherwise, that night gives no value.
4. The average power, counting the stops, is applied to the 24 hours of that day. A day without a value uses the median of its last 7 valid nights within the previous 14 days.

It is never asked about. If a clamp already measures the fridge, the clamp wins. It doesn't work in these cases:

- **An inverter motor that never stops:** there is no rhythm to find and it doesn't appear.
- **A separate fridge and freezer, or two fridges:** the cycles mix. Nothing may come out, or only one of them.
- **Another appliance with a thermostat running all night**, such as a dehumidifier or a pump under 200 W, can be confused with it.
- **During the day** it uses somewhat more, because of the heat and the door opening: the value is an underestimate.

## When it stops being in testing

With 20 answers and at least 5 answered uses that would have been assigned automatically, if it got 90% of those right. Accuracy compares your answer with what it thought before having it. The Aparatos page shows how much is left and how much of the usage has a name.

## What is done with the result

What is confirmed, and what is recognized with 85% or more, appears in «En qué se va» and «Cuándo se usan» as **estimated**. It is deducted from «Resto de la casa» and never exceeds what the clamp measured in that hour: the total always adds up.

## When it gets it wrong

- **Low power.** On the home's total it doesn't see the TV, the lights or anything below 300 W, except the fridge and a computer in use for hours.
- **A computer** used for less than an hour and a half, or idle at under 180 W, isn't seen. A small heater or a large TV with its lights can be taken for one.
- **Similar heating elements.** A kettle, a ring and a water heater are almost identical; only the duration helps.
- **A kettle while you cook** may end up inside the meal.
- **Two appliances turned on at once**, within the same reading, may look like one.
- **Unusual appliances.** The starting values are indicative: until it has your examples, an uncommon model may come out as "unknown".
- **Shelly is slow.** The cloud only sends a new value when usage changes, about 10 seconds later. A shorter pulse may not be seen.

What improves the result most is separating appliances onto different clamps; after that, answering the questions.

The power factor, which tells motors from heating elements, is stored when Shelly provides it, but isn't used yet.

## Where it is in the code

| Step | Function |
|---|---|
| Separate places | `split`, in `src/assistant/mod.rs` |
| Stretches | `heats` and `quiet_runs`, in `src/assistant/detect.rs` |
| A computer | `runs`, in `src/assistant/long.rs` |
| Uses | `cycles` and `join`, in `detect.rs`; `join_cooking` and `is_element`, in `mod.rs` |
| Motor and ending | `motion`, `motor` and `cooled`, in `detect.rs` |
| Features, profiles and confidence | `features`, `PRIORS` and `classify`, in `src/assistant/classify.rs` |
| Waiting | `patience`, in `mod.rs` |
| Order of a pass, questions and answers | `look`, `ask` and `press`, in `src/assistant/run.rs` |
| Queries | `src/assistant/store.rs` |
| Allocating the usage | `src/assistant/known.rs` |

If you change the detection or the classification, raise `VERSION` (`mod.rs`) so that what is stored is reviewed.

The thresholds are constants, with their reason, at the top of each file. To add an appliance: one line in `PRIORS`, its name in `name` (`mod.rs`) and in `APPLIANCES` (`web/src/api.ts`), and a test with its shape.
