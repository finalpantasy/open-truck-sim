//! Play-session boundaries for replaying career saves from the loaded document.
use std::sync::Arc;

use anyhow::Result;
use wts_save::game::{DeliveryResult, Driven, GameSave, Placement};

use super::{SaveState, company_city, stock_minutes, tear_down_delivered};
use crate::save_quick::{self, Taken};

#[derive(Clone, Copy, Default)]
pub(crate) struct Progress {
    pub hours: Option<f32>,
    pub truck_m: f64,
    pub trailer_m: f64,
    pub real_s: f64,
}

impl Progress {
    pub(super) fn from_state(state: &SaveState) -> Self {
        Self { hours: state.clock.hours, truck_m: state.truck.odometer_m, trailer_m: state.trailer_m, real_s: state.real_s }
    }

    fn apply_since(self, previous: Self, game: &mut GameSave, scale: f64) -> Result<()> {
        let err = |e: wts_save::game::Error| anyhow::anyhow!("{e}");
        let start = game.game_time().map_err(err)?;
        let end = self.hours.map_or(start, |hours| stock_minutes(start, hours));
        if self.hours.is_some() {
            game.set_game_time(end).map_err(err)?;
        }
        game.add_driven(Driven {
            distance_km: (self.truck_m - previous.truck_m).max(0.0) * scale / 1000.0,
            trailer_km: (self.trailer_m - previous.trailer_m).max(0.0) * scale / 1000.0,
            game_min: end - start,
            real_min: ((self.real_s.max(0.0) / 60.0) as u32).saturating_sub((previous.real_s.max(0.0) / 60.0) as u32),
            exp_free_roam: Driven::EXP_FREE_ROAM,
            free_roam_limit: Driven::FREE_ROAM_LIMIT,
        }).map_err(err)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct TrailerPose {
    pub placement: Option<Placement>,
    pub coupled: bool,
}

impl TrailerPose {
    pub(crate) fn live(trailer: Option<&wts_drive::TrailerState>, coupled: bool) -> Self {
        let placement = trailer.map(|t| {
            let [x, y, z, w] = t.orientation;
            Placement { pos: t.position, rot: [w, x, y, z] }
        });
        Self { placement, coupled }
    }
}

#[derive(Clone)]
pub(super) enum Event {
    Take { offer: Arc<Taken>, at: Progress, trailer: TrailerPose },
    Delivery { result: Option<DeliveryResult>, at: Progress, trailer: TrailerPose, loaded_job: Option<Arc<wts_save::first::FirstJob>> },
}

/// The live job owns its place in this sequence from installation until delivery. Each successful
/// installation writes a new Take, even when the companies, route and cargo match an earlier job.
pub(super) struct History {
    events: Arc<Vec<Event>>,
    job_open: bool,
    pub first_state: Option<Arc<SaveState>>,
}

impl Default for History {
    fn default() -> Self {
        Self { events: Arc::default(), job_open: true, first_state: None }
    }
}

impl History {
    pub fn snapshot(&self) -> Arc<Vec<Event>> {
        self.events.clone()
    }

    pub fn take(&mut self, offer: Arc<Taken>, at: Progress, trailer: TrailerPose) {
        Arc::make_mut(&mut self.events).push(Event::Take { offer, at, trailer });
        self.job_open = true;
    }

    pub fn accepts_delivery(&self) -> bool {
        self.job_open
    }

    pub fn initial_job(&self) -> bool {
        self.events.is_empty()
    }

    pub fn deliver(&mut self, result: Option<DeliveryResult>, at: Progress, trailer: TrailerPose, loaded_job: Option<Arc<wts_save::first::FirstJob>>) {
        if std::mem::replace(&mut self.job_open, false) {
            Arc::make_mut(&mut self.events).push(Event::Delivery { result, at, trailer, loaded_job });
        }
    }
}

pub(super) struct Replay {
    progress: Progress,
    pub active_quick_job: bool,
    pub finished_company_job: bool,
}

impl Replay {
    pub fn start(game: &mut GameSave, events: &[Event], scale: f64) -> Result<Self> {
        let err = |e: wts_save::game::Error| anyhow::anyhow!("{e}");
        let mut replay = Self { progress: Progress::default(), active_quick_job: false, finished_company_job: false };
        for event in events {
            match event {
                Event::Take { offer, at, trailer } => {
                    at.apply_since(replay.progress, game, scale)?;
                    // A legacy loaded job without a booked result is cleared before another take.
                    // A failed take aborts the write, so a later delivery cannot be bound to that job.
                    save_quick::apply(offer, game, |g| tear_down_delivered(g, false, None), trailer.placement, trailer.coupled)?;
                    replay = Self { progress: *at, active_quick_job: !offer.is_first(), finished_company_job: false };
                }
                Event::Delivery { result, at, trailer, loaded_job } => {
                    at.apply_since(replay.progress, game, scale)?;
                    if let Some(expected) = loaded_job {
                        let matches = game.summary().map_err(err)?.job.is_some_and(|j| {
                            j.cargo.trim_start_matches("cargo.") == expected.cargo.trim_start_matches("cargo.")
                                && company_city(&j.source_company) == expected.source
                                && company_city(&j.target_company) == expected.target
                        });
                        if !matches {
                            anyhow::bail!("the runtime delivery does not match the job in the loaded save");
                        }
                    }
                    if let Some(placement) = trailer.placement {
                        game.set_trailer(placement, trailer.coupled).map_err(err)?;
                    }
                    let player = game.first("player").map_err(err)?;
                    let company_truck = game.id(player, "current_job").ok().flatten().and_then(|j| game.block_of(&j).ok())
                        .is_some_and(|j| game.id(j, "company_truck").ok().flatten().is_some());
                    tear_down_delivered(game, trailer.coupled, *result)?;
                    replay = Self { progress: *at, active_quick_job: false, finished_company_job: company_truck };
                }
            }
        }
        Ok(replay)
    }

    pub fn finish(self, game: &mut GameSave, state: &SaveState, scale: f64) -> Result<()> {
        Progress::from_state(state).apply_since(self.progress, game, scale)
    }
}
