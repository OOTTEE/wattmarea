//! Decide qué aparato es un ciclo comparando sus rasgos con lo habitual de cada uno.

use super::detect::Cycle;

/// Vatios, minutos gastando, minutos de principio a fin, calentamientos y oscilación posterior.
/// En logaritmos: importa la proporción, no la diferencia.
pub type Features = [f64; 5];

/// (mediana, factor que abarca dos de cada tres casos) de cada rasgo.
type Prior = [(f64, f64); 5];

/// Aparatos que se intentan reconocer, con valores orientativos. Los ejemplos de la casa los sustituyen.
const PRIORS: &[(&str, Prior)] = &[
    ("washer", [(2050.0, 1.2), (15.0, 1.8), (20.0, 2.0), (1.5, 1.6), (180.0, 1.7)]),
    ("dishwasher", [(2050.0, 1.2), (16.0, 1.8), (100.0, 2.0), (2.0, 1.5), (25.0, 1.8)]),
    ("dryer", [(1500.0, 1.8), (60.0, 1.8), (75.0, 1.6), (3.0, 2.5), (60.0, 2.5)]),
    ("oven", [(2500.0, 1.3), (20.0, 1.8), (45.0, 1.8), (8.0, 2.0), (30.0, 2.0)]),
    ("hob", [(1700.0, 1.7), (12.0, 2.0), (18.0, 2.0), (6.0, 2.5), (30.0, 2.0)]),
    ("microwave", [(1200.0, 1.25), (2.5, 1.8), (3.0, 1.8), (1.2, 1.5), (30.0, 2.0)]),
    ("hair_dryer", [(1200.0, 1.5), (4.0, 1.8), (5.0, 1.9), (1.4, 1.6), (30.0, 2.0)]),
    ("water_heater", [(1500.0, 1.4), (45.0, 2.0), (60.0, 2.0), (1.5, 1.6), (30.0, 2.0)]),
    ("air", [(1200.0, 1.8), (60.0, 2.5), (100.0, 2.5), (4.0, 3.0), (40.0, 2.0)]),
];
/// Secadora con bomba de calor: mucha menos potencia y sin parar.
const HEAT_PUMP: Prior = [(500.0, 1.5), (80.0, 1.7), (80.0, 1.7), (1.0, 1.5), (30.0, 2.5)];
/// Horno calentando solo unos minutos: mucha potencia y ningún golpe de termostato.
const SHORT_OVEN: Prior = [(3300.0, 1.2), (5.0, 2.0), (6.0, 2.0), (1.2, 1.5), (30.0, 2.0)];
/// Lo que suma terminar enfriando la ropa a favor de la secadora.
const COOLED: f64 = 2.0;
/// Margen alrededor de un uso que alguien marcó como «Otro».
const NEAR_OTHER: f64 = 1.5;
/// Compite siempre, para no forzar una respuesta.
pub const UNKNOWN: &str = "unknown";
const ANYTHING: Prior = [(1500.0, 2.2), (6.0, 3.5), (10.0, 4.0), (2.0, 2.5), (50.0, 3.0)];

/// Peso de los valores orientativos, en número de ejemplos.
const PRIOR_WEIGHT: f64 = 2.0;
/// Margen mínimo: dos usos del mismo aparato nunca son idénticos.
const MIN_SPREAD: f64 = 0.15;
/// Los rasgos se parecen entre sí: contarlos como independientes daría seguridad de más.
const TEMPER: f64 = 0.7;

/// Desde aquí se asigna solo.
pub const SURE: f64 = 0.85;
/// Por debajo ni siquiera es probable.
pub const LIKELY: f64 = 0.5;

pub fn kinds() -> impl Iterator<Item = &'static str> {
    PRIORS.iter().map(|p| p.0)
}

pub fn features(c: &Cycle, motion: f64) -> Features {
    let minutes = |d: chrono::TimeDelta| (d.as_seconds_f64() / 60.0).max(0.2);
    [
        c.watts().max(1.0),
        minutes(c.on()),
        minutes(c.heat_end() - c.start()),
        c.heats.len() as f64,
        // Por debajo de 20 W por minuto es la variación normal de la casa.
        motion.max(20.0),
    ]
    .map(f64::ln)
}

fn log_density(prior: &Prior, examples: &[&Features], x: &Features) -> f64 {
    let n = examples.len() as f64;
    (0..x.len())
        .map(|i| {
            let (m0, s0) = (prior[i].0.ln(), prior[i].1.ln());
            let mean = (PRIOR_WEIGHT * m0 + examples.iter().map(|e| e[i]).sum::<f64>()) / (PRIOR_WEIGHT + n);
            // Hasta tener varios ejemplos no se sabe cuánto varía el aparato.
            let spread: f64 = examples.iter().map(|e| (e[i] - mean).powi(2)).sum();
            let var = ((PRIOR_WEIGHT * s0 * s0 + spread) / (PRIOR_WEIGHT + n)).max(MIN_SPREAD * MIN_SPREAD);
            -0.5 * ((x[i] - mean).powi(2) / var + var.ln())
        })
        .sum::<f64>()
        * TEMPER
}

/// Cuánto se parece a algo que una persona ha dicho que es «Otro». Solo cuenta si no hay ninguna
/// respuesta de los candidatos más cerca: una equivocación no debe tapar un aparato conocido.
fn like_other(examples: &[(String, Features)], candidates: &[&str], x: &Features) -> Option<f64> {
    let far = |e: &Features| e.iter().zip(x).map(|(a, b)| (a - b).powi(2)).sum::<f64>();
    let nearest = |other: bool| {
        examples
            .iter()
            .filter(|(k, _)| if other { k == "other" } else { candidates.contains(&k.as_str()) })
            .map(|(_, e)| far(e))
            .min_by(f64::total_cmp)
    };
    let d = nearest(true)?;
    if nearest(false).is_some_and(|known| known <= d) {
        return None;
    }
    let var = NEAR_OTHER.ln().powi(2);
    Some(-0.5 * (d / var + x.len() as f64 * var.ln()) * TEMPER)
}

/// Lo máximo que se promete según los ejemplos confirmados de ese aparato.
fn cap(examples: usize) -> f64 {
    match examples {
        0 => 0.6,
        1 | 2 => 0.8,
        _ => 0.95,
    }
}

/// Probabilidad de cada candidato, de mayor a menor. Suman 1 con `UNKNOWN`.
pub fn classify(
    x: &Features,
    candidates: &[&str],
    examples: &[(String, Features)],
    cut: bool,
    cooled: bool,
) -> Vec<(String, f64)> {
    let of =
        |kind: &str| -> Vec<&Features> { examples.iter().filter(|e| e.0 == kind).map(|e| &e.1).collect() };
    let mut scores: Vec<(&str, f64, f64)> = PRIORS
        .iter()
        .filter(|p| candidates.contains(&p.0))
        .map(|(kind, prior)| {
            let ex = of(kind);
            let mut score = log_density(prior, &ex, x);
            match *kind {
                "dryer" => {
                    score = score.max(log_density(&HEAT_PUMP, &ex, x)) + if cooled { COOLED } else { 0.0 }
                }
                "oven" => score = score.max(log_density(&SHORT_OVEN, &ex, x)),
                _ => {}
            }
            (*kind, score, cap(ex.len()))
        })
        .collect();
    let unknown = log_density(&ANYTHING, &[], x);
    let other = like_other(examples, candidates, x).unwrap_or(f64::MIN);
    scores.push((UNKNOWN, unknown.max(other), 1.0));
    let top = scores.iter().map(|s| s.1).fold(f64::MIN, f64::max);
    let sum: f64 = scores.iter().map(|s| (s.1 - top).exp()).sum();
    let mut spare = 0.0;
    let mut out: Vec<(String, f64)> = scores
        .into_iter()
        .map(|(kind, score, cap)| {
            let p = (score - top).exp() / sum;
            // Con lecturas perdidas los rasgos son menos fiables.
            let limit = if kind == UNKNOWN { 1.0 } else { cap * if cut { 0.8 } else { 1.0 } };
            spare += (p - limit).max(0.0);
            (kind.to_owned(), p.min(limit))
        })
        .collect();
    out.last_mut().expect("siempre está el desconocido").1 += spare;
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUSE: &[&str] = &["washer", "dishwasher", "oven", "hob", "microwave"];

    fn f(watts: f64, on: f64, total: f64, heats: f64, after: f64) -> Features {
        [watts, on, total, heats, after].map(f64::ln)
    }
    fn best(x: Features, examples: &[(String, Features)]) -> (String, f64) {
        classify(&x, HOUSE, examples, false, false).remove(0)
    }

    #[test]
    fn typical_cycles_without_examples() {
        for (kind, x) in [
            ("dishwasher", f(2050.0, 15.0, 140.0, 2.0, 25.0)),
            ("washer", f(2000.0, 16.0, 16.0, 1.0, 300.0)),
            ("microwave", f(1200.0, 2.0, 2.0, 1.0, 20.0)),
            ("oven", f(2600.0, 22.0, 50.0, 9.0, 20.0)),
            // Un solo calentamiento y mucho motor después.
            ("washer", f(1915.0, 12.8, 12.8, 1.0, 216.0)),
        ] {
            let (got, p) = best(x, &[]);
            assert_eq!(got, kind);
            assert!(p <= 0.6, "sin ejemplos no se promete más: {p}");
        }
        // Muy lejos de todo lo conocido.
        assert_eq!(best(f(6000.0, 300.0, 300.0, 1.0, 900.0), &[]).0, UNKNOWN);
    }

    #[test]
    fn both_kinds_of_dryer() {
        for x in [f(1800.0, 60.0, 75.0, 3.0, 50.0), f(400.0, 70.0, 70.0, 1.0, 20.0)] {
            let r = classify(&x, &["dryer", "oven", "microwave"], &[], false, false);
            assert_eq!(r[0].0, "dryer", "{r:?}");
        }
    }

    #[test]
    fn a_short_oven_is_told_by_its_power() {
        let kitchen = &["dryer", "oven", "microwave"];
        let r = classify(&f(3400.0, 2.7, 2.7, 1.0, 20.0), kitchen, &[], false, false);
        assert_eq!(r[0].0, "oven", "{r:?}");
        let r = classify(&f(1120.0, 1.3, 1.3, 1.0, 20.0), kitchen, &[], false, false);
        assert_eq!(r[0].0, "microwave", "{r:?}");
        // Un hervidor en el total de la casa no pasa a ser un horno.
        assert_ne!(best(f(2100.0, 3.0, 3.0, 1.0, 20.0), &[]).0, "oven");
    }

    #[test]
    fn other_teaches_what_not_to_confuse() {
        // Un hervidor, y una casa donde la vitro ya se conoce.
        let kettle = f(1700.0, 4.0, 5.0, 2.0, 25.0);
        let hob = |k: f64| ("hob".to_owned(), f(1500.0 * k, 12.0 * k, 16.0 * k, 5.0, 25.0));
        let mut examples = vec![hob(0.7), hob(1.0), hob(1.3)];
        let p = |x: &Features, ex: &[(String, Features)]| {
            classify(x, HOUSE, ex, false, false).into_iter().find(|g| g.0 == "hob").unwrap().1
        };
        let (before, usual) = (p(&kettle, &examples), p(&hob(1.1).1, &examples));
        examples.push(("other".to_owned(), f(1650.0, 4.2, 5.0, 2.0, 25.0)));
        assert!(p(&kettle, &examples) < before / 2.0, "{before} {}", p(&kettle, &examples));
        assert_eq!(p(&hob(1.1).1, &examples), usual, "lo que se parece a la vitro no cambia");
        // Un «Otro» equivocado encima de un ejemplo bueno tampoco lo tapa.
        examples.push(("other".to_owned(), hob(1.0).1));
        assert_eq!(p(&hob(1.0).1, &examples), p(&hob(1.0).1, &examples[..3]));
    }

    #[test]
    fn cooling_down_points_to_a_dryer() {
        let x = f(1000.0, 25.0, 25.0, 1.0, 20.0);
        let p = |cooled| {
            let r = classify(&x, &["dryer", "washer", "air"], &[], false, cooled);
            r.into_iter().find(|g| g.0 == "dryer").unwrap().1
        };
        assert!(p(true) > p(false), "{} {}", p(true), p(false));
    }

    #[test]
    fn probabilities_add_up_and_only_include_candidates() {
        let r = classify(&f(2050.0, 15.0, 140.0, 2.0, 25.0), &["dryer", "oven"], &[], true, false);
        assert!((r.iter().map(|x| x.1).sum::<f64>() - 1.0).abs() < 1e-9);
        assert_eq!(r.len(), 3);
        assert!(r.iter().all(|(k, p)| k == UNKNOWN || *p <= 0.48 + 1e-9));
    }

    #[test]
    fn examples_teach_and_unlock_certainty() {
        // Un lavavajillas raro, con un solo calentamiento corto.
        let odd = f(1500.0, 8.0, 8.0, 1.0, 20.0);
        let example = |k: f64| ("dishwasher".to_owned(), f(1500.0 * k, 8.0 * k, 8.0 * k, 1.0, 20.0));
        let p = |n: usize| {
            classify(
                &odd,
                HOUSE,
                &[example(1.0), example(1.05), example(0.95), example(1.0), example(1.02)][..n],
                false,
                false,
            )
            .into_iter()
            .find(|x| x.0 == "dishwasher")
            .unwrap()
            .1
        };
        assert!(p(0) < p(1) && p(1) < p(3) && p(3) < p(5), "{} {} {} {}", p(0), p(1), p(3), p(5));
        assert!(p(5) >= SURE);
    }
}
