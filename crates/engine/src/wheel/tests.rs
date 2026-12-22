use super::*;
use serde_json::json;

fn example() -> Value {
    let mut records =
        IDS.map(|id| json!({"id":id,"isActive":id=="SW_CUSTOM" || id=="SW_STANDARD"}));
    let up = json!({
        "scrollSteps":37,"scrollTension":42,
        "coordinates":{
            "pLeft":{"x":0,"y":330},
            "pMidLeft":{"x":5.2,"y":137.6},
            "pMid":{"x":112,"y":75.6},
            "pMidRight":{"x":150,"y":281},
            "pRight":{"x":520,"y":330}
        }
    });
    let mut down = up.clone();
    down["scrollSteps"] = json!(21);
    records[5] = json!({"id":"SW_CUSTOM","isActive":true,"isLinkedCurves":false,
        "upDirection":up,"downDirection":down});
    json!({"activeStage":"SW_CUSTOM","scrollWheelStages":records,
        "browsingModeApplicationList":[{"path":"C:\\Apps\\Browser.exe"}]})
}
#[test]
fn custom_profile_preserves_order_curves_and_active_stage() {
    let mut source = example();
    source["scrollWheelStages"]
        .as_array_mut()
        .unwrap()
        .swap(5, 1);
    let Preference::Wheel(w) = import(&source).unwrap() else {
        panic!()
    };
    assert_eq!(w.order, [0, 5, 2, 3, 4, 1]);
    assert_eq!(w.active, 5);
    assert_eq!(w.enabled, [true, false, false, false, false, true]);
    assert_eq!(w.curves[0].steps, 37);
    assert_eq!(w.curves[1].steps, 21);
    assert_eq!(w.curves[0].points[1].xy(), (5.2, 137.6));
    assert_eq!(w.apps, ["Browser.exe"]);
    assert!(!w.linked);
    assert_eq!(w.curves[0].reflected().reflected(), w.curves[0]);
    let round: Wheel = serde_json::from_slice(&serde_json::to_vec(&w).unwrap()).unwrap();
    assert_eq!(round, *w);
}
#[test]
fn malformed_or_duplicate_stage_cannot_be_applied() {
    let mut source = example();
    source["scrollWheelStages"][2]["id"] = json!("SW_STANDARD");
    assert!(import(&source).is_none());
    let mut source = example();
    source["scrollWheelStages"][5]["upDirection"]["scrollSteps"] = json!(0);
    assert!(import(&source).is_none());
    let mut source = example();
    source["scrollWheelStages"][5]["downDirection"]["coordinates"]["pMid"]["x"] = json!(700);
    assert!(import(&source).is_none());
}
#[test]
fn disabling_stages_always_leaves_one_active() {
    let mut w = Wheel::default();
    for id in 0..6 {
        w.set_enabled(id, false);
        assert!(w.valid());
    }
    assert_eq!(w.active, 4);
    assert_eq!(w.enabled.iter().filter(|&&v| v).count(), 1);
}

#[test]
fn dragging_past_other_handles_preserves_valid_curves() {
    let mut c = Curve::default();
    for i in [1, 3, 2, 3, 1, 2] {
        for (x, y) in [(0., 330.), (520., 0.), (450., 76.), (340., 102.)] {
            c.drag(i, x, y);
            assert!(c.valid() && c.reflected().valid());
        }
    }
}
