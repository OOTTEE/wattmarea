//! The appliance assistant: finding uses, estimating the fridge and asking on Telegram.

use chrono::Utc;
use tokio::task::JoinSet;

use super::every;
use crate::{AppState, assistant};

pub(super) fn start(s: &AppState, jobs: &mut JoinSet<()>) {
    every(jobs, "aparatos", 300, s, |s| async move { assistant::detect(&s, Utc::now()).await });
    every(jobs, "nevera", 1800, s, |s| async move { assistant::estimate_fridge(&s, Utc::now()).await });
    every(jobs, "preguntas", 300, s, |s| async move { assistant::ask(&s, Utc::now()).await });
}
