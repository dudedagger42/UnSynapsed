use super::*;

#[test]
fn linked_speaker_eq_never_rewrites_the_saved_curve() {
    use crate::catalog::speakers::v2;
    for pid in [v2::PRO, v2::V2, v2::X] {
        let p = &PRODUCTS[&pid];
        assert!(p.controls.contains(&Control::PlaybackEq));
        assert!(!Output.native(p));
        let choices = Output.choices(p);
        assert!(choices.iter().any(|m| matches!(m, Mode::Preset(_))));
        for choice in choices {
            let mut profile = Profiles::default();
            profile.set(Output, Some(choice));
            assert!(profile.valid(p.model));
            assert!(commands(&Rules::from([(p.model, profile)]), &[pid]).is_empty());
        }
    }
}

#[test]
fn every_game_card_has_real_presets_and_validates_its_saved_choices() {
    let mut n = [0usize; 2];
    let mut direct = 0;
    for p in PRODUCTS.values().filter(|p| p.model == p.pid) {
        for (index, key) in Field::ALL.into_iter().enumerate() {
            let choices = key.choices(p);
            if !key.available(p.model) {
                assert!(choices.is_empty());
                continue;
            }
            n[index] += 1;
            if key == Output && key.native(p) {
                direct += 1;
            }
            assert!(
                choices
                    .iter()
                    .filter(|m| matches!(m, Mode::Preset(_)))
                    .count()
                    >= 3,
                "{} {:?}",
                p.pid,
                choices
            );
            for choice in choices {
                let mut profile = Profiles::default();
                profile.set(key, Some(choice));
                assert!(profile.valid(p.model));
            }
        }
    }
    assert_eq!(n, [36, 2]);
    assert!(direct >= 10);
}
#[test]
fn two_games_override_only_requested_columns_and_closing_restores_the_previous_game() {
    const MODEL: u16 = 1383;
    let mut games = Games::new();
    let mut set = |key: &str, field, choice| {
        games
            .entry(key.into())
            .or_default()
            .audio
            .entry(MODEL)
            .or_default()
            .set(field, Some(choice));
    };
    set("first", Output, Mode::Preset("Game".into()));
    set("first", Haptics, Mode::Preset("Controlled".into()));
    set("next", Output, Mode::Preset("Movie".into()));
    let mut running = vec!["first".into(), "next".into()];
    let overrides = wanted(&games, &running);
    assert_eq!(
        commands(&overrides, &[MODEL]),
        Request::from([
            ((MODEL, Output), "Movie".into()),
            ((MODEL, Haptics), "Controlled".into())
        ])
    );
    assert!(commands(&overrides, &[MODEL, 0x568]).is_empty());
    assert!(commands(&overrides, &[]).is_empty());
    let copy: Games = serde_json::from_str(&serde_json::to_string(&games).unwrap()).unwrap();
    assert_eq!(copy, games);
    running.pop();
    assert_eq!(
        commands(&wanted(&games, &running), &[MODEL])[&(MODEL, Output)],
        "Game"
    );
    running.clear();
    assert!(wanted(&games, &running).is_empty());
}
