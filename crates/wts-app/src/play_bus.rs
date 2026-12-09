//! Data bus for `ots play` behind `--bus` (gps-complete.md 8.5): the `navigation` channel carries the GPS route's
//! shown pair, each clamped at 0, and 0 / 0 with no route. Without `--bus` nothing is made and nothing runs per
//! frame. The job's GPS update (freight.rs `GpsStrip`) leaves the pair here; the frame loop publishes it.

use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use wts_bus::{Bus, ChannelDesc, NAVIGATION, Navigation, Publisher, Server, ServerConfig, Stamp};

/// The shown pair as f32 bits (distance high, time low); 0 is 0 / 0.
static NAV: AtomicU64 = AtomicU64::new(0);

/// The job's shown pair this frame (8.2), or None with no route or an invalid one.
pub fn set_navigation(pair: Option<[f64; 2]>) {
    let [d, t] = pair.map_or([0.0; 2], wts_nav::gps::shown::telemetry);
    NAV.store((u64::from(d.to_bits()) << 32) | u64::from(t.to_bits()), Ordering::Relaxed);
}

/// The `navigation` record now (8.5).
pub fn navigation() -> Navigation {
    let v = NAV.load(Ordering::Relaxed);
    Navigation { distance: f32::from_bits((v >> 32) as u32), time: f32::from_bits(v as u32) }
}

/// The bus, its server and the navigation publisher.
pub struct PlayBus {
    _server: Server,
    nav: Publisher<Navigation>,
    _bus: Bus,
}

impl PlayBus {
    /// Takes `--bus` from the arguments; with it, makes the bus, registers `navigation` and serves it.
    pub fn take(args: &mut Vec<String>) -> Result<Option<Self>> {
        let Some(i) = args.iter().position(|a| a == "--bus") else { return Ok(None) };
        args.remove(i);
        let bus = Bus::new();
        let nav = bus.register::<Navigation>(ChannelDesc::state(NAVIGATION.0, NAVIGATION.1)).map_err(|e| anyhow::anyhow!("bus: {e:?}"))?;
        let server = Server::start(&bus, ServerConfig::default()).context("bus server")?;
        Ok(Some(Self { _server: server, nav, _bus: bus }))
    }

    /// Publishes this frame's navigation record.
    pub fn frame(&mut self, tick: u64, time_s: f64) {
        let _ = self.nav.publish(Stamp { tick, time_ns: (time_s * 1e9) as u64 }, &navigation());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 8.5: the pair is published as the route shows it, clamped at 0; with no route it is 0 / 0. One test: `NAV`
    /// is shared.
    #[test]
    fn s8_5_navigation_is_the_shown_pair_clamped_and_zero_without_a_route() {
        let bus = Bus::new();
        let mut p = bus.register::<Navigation>(ChannelDesc::state(NAVIGATION.0, NAVIGATION.1)).unwrap();
        // Barstow start (8.4): 333,627.0 / 15,837.7.
        set_navigation(Some([333_627.0, 15_837.7]));
        let n = navigation();
        assert_eq!((n.distance, n.time), (333_627.0, 15_837.7_f32));
        assert!(p.publish(Stamp { tick: 1, time_ns: 0 }, &n).is_ok());
        // Past the target: clamped at 0.
        set_navigation(Some([-12.5, -3.0]));
        let n = navigation();
        assert_eq!((n.distance, n.time), (0.0, 0.0));
        // No route (or an invalid one): 0 / 0.
        set_navigation(Some([10.0, 1.0]));
        set_navigation(None);
        let n = navigation();
        assert_eq!((n.distance, n.time), (0.0, 0.0));
        assert!(p.publish(Stamp { tick: 2, time_ns: 0 }, &n).is_ok());
    }
}
