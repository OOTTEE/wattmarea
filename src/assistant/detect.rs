//! Encuentra encendidos en la potencia: escalones, parejas de subida y bajada, y ciclos.
//! Funciones puras. Basado en el método de Hart para un solo medidor.

use chrono::{DateTime, TimeDelta, Utc};

/// Por debajo hay luces, motores pequeños y la nevera: no se distinguen en el total de la casa.
pub const MIN_WATTS: f64 = 300.0;
/// Variaciones menores no forman parte de un escalón.
const NOISE: f64 = 25.0;
/// De vuelta a esta distancia del nivel de partida, no queda nada encendido.
const NEAR_BASE: f64 = 150.0;
/// Sin lecturas durante más tiempo, el ciclo queda marcado como incompleto.
const HOLE: TimeDelta = TimeDelta::minutes(2);
/// Con un hueco así no se sabe qué ha pasado: se cierra todo.
const BLIND: TimeDelta = TimeDelta::minutes(15);
/// Un escalón que no se cierra en este tiempo es una deriva, no un aparato.
const MAX_ON: TimeDelta = TimeDelta::hours(6);
/// Golpes seguidos del termostato de un horno, una vitro o una secadora.
const PULSE_GAP: TimeDelta = TimeDelta::minutes(10);
/// Un lavavajillas puede tardar más de dos horas entre calentar para lavar y para secar.
pub const HEAT_GAP: TimeDelta = TimeDelta::minutes(150);
/// Duración a partir de la que un calentamiento puede tener otro mucho después.
const LONG_HEAT: TimeDelta = TimeDelta::minutes(4);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub at: DateTime<Utc>,
    pub watts: f64,
}

/// Un tramo con el aparato gastando.
#[derive(Debug, Clone, PartialEq)]
pub struct Heat {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub watts: f64,
    /// Seguía encendido en la última lectura.
    pub open: bool,
    /// Faltan lecturas dentro.
    pub cut: bool,
}

impl Heat {
    pub fn long(&self) -> TimeDelta {
        self.to - self.from
    }
}

/// Un uso completo de un aparato.
#[derive(Debug, Clone, PartialEq)]
pub struct Cycle {
    pub heats: Vec<Heat>,
}

impl Cycle {
    pub fn start(&self) -> DateTime<Utc> {
        self.heats[0].from
    }
    pub fn end(&self) -> DateTime<Utc> {
        self.heats.iter().map(|h| h.to).max().expect("un ciclo tiene al menos un tramo")
    }
    pub fn on(&self) -> TimeDelta {
        self.heats.iter().map(Heat::long).sum()
    }
    pub fn wh(&self) -> f64 {
        self.heats.iter().map(|h| h.watts * h.long().as_seconds_f64() / 3600.0).sum()
    }
    /// Potencia media con el aparato gastando.
    pub fn watts(&self) -> f64 {
        self.wh() * 3600.0 / self.on().as_seconds_f64().max(1.0)
    }
    pub fn open(&self) -> bool {
        self.heats.iter().any(|h| h.open)
    }
    pub fn cut(&self) -> bool {
        self.heats.iter().any(|h| h.cut)
    }
}

struct On {
    from: DateTime<Utc>,
    watts: f64,
    cut: bool,
}

#[derive(Default)]
struct Tracker {
    open: Vec<On>,
    /// Nivel antes del primer encendido.
    base: f64,
    done: Vec<Heat>,
}

impl Tracker {
    fn close(&mut self, i: usize, to: DateTime<Utc>) {
        let on = self.open.remove(i);
        if to > on.from {
            self.done.push(Heat { from: on.from, to, watts: on.watts, open: false, cut: on.cut });
        }
    }

    fn close_all(&mut self, to: DateTime<Utc>) {
        while !self.open.is_empty() {
            self.close(0, to);
        }
    }

    fn rise(&mut self, at: DateTime<Utc>, before: f64, watts: f64) {
        if self.open.is_empty() {
            self.base = before;
        }
        self.open.push(On { from: at, watts, cut: false });
    }

    fn fall(&mut self, at: DateTime<Utc>, watts: f64) {
        // El encendido más parecido. A igualdad, el último.
        let near = |p: f64| (p - watts).abs() <= (0.2 * p).max(100.0);
        let best = (0..self.open.len()).rev().filter(|&i| near(self.open[i].watts)).min_by(|&a, &b| {
            (self.open[a].watts - watts).abs().total_cmp(&(self.open[b].watts - watts).abs())
        });
        if let Some(i) = best {
            // La media de subida y bajada compensa cambios pequeños de por medio.
            self.open[i].watts = (self.open[i].watts + watts) / 2.0;
            return self.close(i, at);
        }
        // Baja sin apagarse, como una vitro a menos potencia: el tramo sigue con lo que queda.
        if let Some(i) = (0..self.open.len()).rev().find(|&i| self.open[i].watts > watts) {
            let rest = self.open[i].watts - watts;
            self.close(i, at);
            if rest >= MIN_WATTS / 2.0 {
                self.open.push(On { from: at, watts: rest, cut: false });
            }
            return;
        }
        // Se han apagado varios a la vez.
        let mut left = watts;
        while let Some(i) = (0..self.open.len()).rev().find(|&i| self.open[i].watts <= left + 100.0) {
            left -= self.open[i].watts;
            self.close(i, at);
        }
    }
}

/// Tramos de encendido, por orden de inicio.
pub fn heats(samples: &[Sample]) -> Vec<Heat> {
    let mut t = Tracker::default();
    let mut i = 1;
    while i < samples.len() {
        let (prev, now) = (samples[i - 1], samples[i]);
        let gap = now.at - prev.at;
        if gap > BLIND {
            t.open.iter_mut().for_each(|o| o.cut = true);
            t.close_all(prev.at);
            i += 1;
            continue;
        }
        if gap > HOLE {
            t.open.iter_mut().for_each(|o| o.cut = true);
        }
        // Un encendido puede llegar repartido en dos o tres lecturas seguidas.
        let up = now.watts > prev.watts;
        let mut last = i;
        while last + 1 < samples.len()
            && samples[last + 1].at - samples[last].at <= HOLE
            && (samples[last].watts - samples[last - 1].watts).abs() >= NOISE
            && (samples[last + 1].watts - samples[last].watts).abs() >= NOISE
            && (samples[last + 1].watts > samples[last].watts) == up
        {
            last += 1;
        }
        let step = samples[last].watts - prev.watts;
        if step >= MIN_WATTS {
            t.rise(now.at, prev.watts, step);
        } else if step <= -MIN_WATTS {
            t.fall(now.at, -step);
        }
        let level = samples[last];
        if !t.open.is_empty() && level.watts <= t.base + NEAR_BASE {
            t.close_all(now.at);
        }
        while let Some(i) = t.open.iter().position(|o| level.at - o.from > MAX_ON) {
            t.open.remove(i);
        }
        i = last + 1;
    }
    if let Some(end) = samples.last() {
        for o in t.open.drain(..).filter(|o| o.from < end.at) {
            t.done.push(Heat { from: o.from, to: end.at, watts: o.watts, open: true, cut: o.cut });
        }
    }
    t.done.sort_by_key(|h| h.from);
    t.done
}

/// Junta los tramos que parecen del mismo uso.
pub fn cycles(heats: Vec<Heat>) -> Vec<Cycle> {
    let mut out: Vec<Cycle> = Vec::new();
    for h in heats {
        let same = |c: &Cycle| {
            let end = c.end();
            // Dos tramos a la vez son dos aparatos.
            if h.from < end {
                return None;
            }
            let gap = h.from - end;
            let diff = (c.watts() - h.watts).abs() / c.watts().max(h.watts);
            let pulses = gap <= PULSE_GAP && diff <= 0.4;
            let far = gap <= HEAT_GAP
                && diff <= 0.15
                && h.long() >= LONG_HEAT
                && c.heats.iter().any(|x| x.long() >= LONG_HEAT);
            (pulses || far).then_some((gap, diff))
        };
        let best = out
            .iter()
            .enumerate()
            .filter_map(|(i, c)| Some((i, same(c)?)))
            .min_by(|(_, a), (_, b)| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        match best {
            Some((i, _)) => out[i].heats.push(h),
            None => out.push(Cycle { heats: vec![h] }),
        }
    }
    out
}

/// Vatios por encima de lo normal en los minutos siguientes al último calentamiento: el centrifugado
/// de una lavadora se ve aquí y un lavavajillas apenas deja rastro.
pub fn after_peak(samples: &[Sample], c: &Cycle) -> f64 {
    let level = |from, to, q: f64| {
        let mut v: Vec<f64> = samples.iter().filter(|s| s.at >= from && s.at < to).map(|s| s.watts).collect();
        v.sort_by(f64::total_cmp);
        (!v.is_empty()).then(|| v[((v.len() - 1) as f64 * q) as usize])
    };
    let (start, end) = (c.start(), c.end());
    let before = level(start - TimeDelta::minutes(15), start, 0.5);
    let after = level(end + TimeDelta::minutes(1), end + TimeDelta::minutes(35), 0.9);
    before.zip(after).map_or(0.0, |(b, a)| (a - b).max(0.0))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use chrono::TimeZone;

    pub fn t(secs: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 20, 0, 0, 0).unwrap() + TimeDelta::seconds(secs)
    }

    /// Una lectura cada 10 s a partir de (segundo, vatios); cada nivel dura hasta el siguiente.
    pub fn trace(levels: &[(i64, f64)], until: i64) -> Vec<Sample> {
        (0..until / 10)
            .map(|i| {
                let s = i * 10;
                let watts = levels.iter().rev().find(|(from, _)| *from <= s).map_or(0.0, |l| l.1);
                Sample { at: t(s), watts }
            })
            .collect()
    }

    fn spans(h: &[Heat]) -> Vec<(i64, i64, f64)> {
        h.iter().map(|h| ((h.from - t(0)).num_seconds(), (h.to - t(0)).num_seconds(), h.watts)).collect()
    }

    #[test]
    fn a_rise_in_two_readings_is_one_heat() {
        let s = trace(&[(0, 100.0), (600, 1400.0), (610, 2100.0), (900, 2040.0), (1200, 110.0)], 2000);
        assert_eq!(spans(&heats(&s)), [(600, 1200, (2000.0 + 1930.0) / 2.0)]);
    }

    #[test]
    fn overlapping_devices_are_told_apart() {
        // +2000, +1000, −2000, −1000.
        let s = trace(&[(0, 100.0), (600, 2100.0), (900, 3100.0), (1200, 1100.0), (1500, 100.0)], 2000);
        assert_eq!(spans(&heats(&s)), [(600, 1200, 2000.0), (900, 1500, 1000.0)]);
        assert_eq!(cycles(heats(&s)).len(), 2);
    }

    #[test]
    fn several_switched_off_at_once() {
        let s = trace(&[(0, 100.0), (600, 1100.0), (900, 2600.0), (1200, 100.0)], 2000);
        assert_eq!(spans(&heats(&s)), [(600, 1200, 1000.0), (900, 1200, 1500.0)]);
    }

    #[test]
    fn lowering_the_hob_splits_the_heat_but_not_the_cycle() {
        let s = trace(&[(0, 100.0), (600, 1900.0), (900, 1300.0), (1200, 100.0)], 2000);
        assert_eq!(spans(&heats(&s)), [(600, 900, 1800.0), (900, 1200, 1200.0)]);
        assert_eq!(cycles(heats(&s)).len(), 1);
    }

    #[test]
    fn distant_heats_of_the_same_power_are_one_cycle() {
        let two = |second| {
            let s = trace(
                &[(0, 100.0), (600, 2100.0), (1200, 100.0), (second, 2110.0), (second + 400, 100.0)],
                second + 2000,
            );
            cycles(heats(&s)).len()
        };
        assert_eq!(two(1200 + 130 * 60), 1);
        assert_eq!(two(1200 + 200 * 60), 2);
        // Dos hervidores separados una hora no son un ciclo.
        let s = trace(&[(0, 100.0), (600, 2100.0), (750, 100.0), (4000, 2100.0), (4150, 100.0)], 5000);
        assert_eq!(cycles(heats(&s)).len(), 2);
    }

    #[test]
    fn small_changes_and_missing_readings() {
        assert!(heats(&trace(&[(0, 100.0), (300, 250.0), (600, 90.0)], 900)).is_empty());
        assert!(heats(&[]).is_empty());
        let mut s = trace(&[(0, 100.0), (600, 2100.0), (3000, 100.0)], 4000);
        s.retain(|x| !(t(1000)..t(1300)).contains(&x.at));
        let h = heats(&s);
        assert_eq!((spans(&h), h[0].cut), (vec![(600, 3000, 2000.0)], true));
        s.retain(|x| !(t(1000)..t(2500)).contains(&x.at));
        assert_eq!(spans(&heats(&s)), [(600, 990, 2000.0)]);
    }

    #[test]
    fn a_running_device_stays_open() {
        let c = cycles(heats(&trace(&[(0, 100.0), (600, 2100.0)], 1000)));
        assert!(c[0].open());
        assert_eq!((c[0].end(), c[0].on().num_seconds()), (t(990), 390));
    }
}
