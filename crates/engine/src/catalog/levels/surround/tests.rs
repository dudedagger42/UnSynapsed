use super::{
    dsp::{Sink, Tap},
    *,
};

#[test]
fn audio_workers_resolve_endpoints_for_the_selected_usb_unit() {
    use crate::catalog::units::{Scope, Unit, selected};

    let (route, _) = route();
    let mut workers = [b"left".as_slice(), b"right".as_slice()].map(|port| {
        let unit = Unit::new(route.pid, port, 1);
        Scope::Device(unit).run(|| {
            Session::spawn(
                route,
                "test".into(),
                Mix::default(),
                Mode::Live,
                move |_| {
                    assert_eq!(selected(), Some(unit));
                    Ok(())
                },
            )
            .unwrap()
        })
    });
    assert_eq!(selected(), None);
    for worker in &mut workers {
        worker.handle.take().unwrap().join().unwrap().unwrap();
    }
}

fn route() -> (Route, outputs::Endpoints) {
    (
        Route {
            pid: 1392,
            front: Some(outputs::key("a")),
            rear: Some(outputs::key("b")),
            source: None,
        },
        (
            "a".into(),
            vec![
                ("a".into(), "front".into(), None),
                ("b".into(), "rear".into(), Some(1392)),
                ("c".into(), "loopback".into(), None),
            ],
        ),
    )
}
#[test]
fn front_is_never_wired_back_into_its_own_monitor() {
    let (mut r, mut endpoints) = route();
    let active = r.resolve(&endpoints, Mode::Live).unwrap();
    assert_eq!(active.source, Some(Source::Monitor("a".into())));
    assert!(active.front.is_none());
    assert_eq!(active.rear, "b");
    let demo = r.resolve(&endpoints, Mode::Test).unwrap();
    assert!(demo.source.is_none());
    assert_eq!(demo.front.as_deref(), Some("a"));
    r.source = r.front;
    assert!(r.resolve(&endpoints, Mode::Live).is_err());
    r.source = r.rear;
    assert!(r.resolve(&endpoints, Mode::Live).is_err());
    r.source = Some(outputs::key("c"));
    assert_eq!(
        r.resolve(&endpoints, Mode::Live).unwrap().front.as_deref(),
        Some("a")
    );
    endpoints.1[1].2 = None;
    assert!(r.resolve(&endpoints, Mode::Live).is_err());
}
fn block(s: &mut Sink, frames: usize) -> Vec<f32> {
    let mut out = vec![0.; frames * 2];
    s.render(out.len(), 2, |i, v| out[i] = v);
    out
}
#[test]
fn alignment_controls_the_correct_side_and_test_has_no_live_input() {
    for (rear, delay) in [(true, 10), (false, -10)] {
        let shared = Shared::new(Mix {
            delay,
            ..Mix::default()
        });
        let mut a = Sink::new(shared.clone(), Mode::Align, 48000, rear, None);
        let mut b = Sink::new(shared.clone(), Mode::Align, 48000, !rear, None);
        assert!(block(&mut a, 240).iter().all(|v| *v == 0.));
        shared.opened.store(true, Ordering::Release);
        assert!(block(&mut a, 480).iter().all(|v| *v == 0.));
        let test = block(&mut b, 480);
        assert!(test.iter().any(|v| v.abs() > 0.01));
        assert!(test.iter().all(|v| v.abs() <= 0.045));
        assert!(block(&mut a, 480).iter().any(|v| v.abs() > 0.01));
        shared.stop();
        assert!(block(&mut b, 240).iter().all(|v| *v == 0.));
    }
}
#[test]
fn mirror_and_mute_change_during_playback() {
    let shared = Shared::new(Mix::default());
    let tap = Tap::new(48000);
    tap.feed(12000, 2, |_| 0.5);
    let mut s = Sink::new(shared.clone(), Mode::Live, 44100, true, Some(tap));
    shared.opened.store(true, Ordering::Release);
    assert!(block(&mut s, 1000).iter().all(|v| *v == 0.));
    shared.mix.lock().unwrap().duplicate = true;
    assert!(block(&mut s, 1000).iter().all(|v| (*v - 0.4).abs() < 0.002));
    shared.mix.lock().unwrap().mute = true;
    assert!(block(&mut s, 100).iter().all(|v| *v == 0.));
}
