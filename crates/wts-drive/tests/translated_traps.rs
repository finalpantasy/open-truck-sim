//! A normal drive (truck plus loaded trailer, the `sim_bench` scene) stops no translated stock function: every
//! call of the switch points in `src/translated.rs` ran the translation, none fell back unexpectedly. Skips when
//! the game install is missing.

#[path = "../examples/sim_bench/scene.rs"]
mod scene;

#[test]
fn normal_ticks_trap_nothing() {
    let Ok(mut truck) = scene::build() else {
        eprintln!("no game install: skipped");
        return;
    };
    let mut world = scene::strip();
    let mut state = truck.tick(Default::default(), &scene::view(&mut world, scene::START));
    for i in 0..1200 {
        let view = scene::view(&mut world, state.position);
        state = truck.tick(scene::input(i, state.speed), &view);
    }
    assert_eq!(wts_drive::translated::trap_total(), 0, "translated functions stopped during a normal drive");
    assert_eq!(wts_drive::translated::fallback_total(), 0, "a switch point fell back to the clean rule on a guard during a normal drive");
    eprintln!("{} (stock path live: {})", wts_drive::translated::path(), wts_drive::translated::stock_live());
}
