use super::*;
use anyhow::Result;
use std::{fs, os::unix::fs::PermissionsExt};

#[test]
fn native_and_flatpak_libraries_resolve_executables_across_xdg_locations() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().canonicalize()?;
    let config = home.join("Custom Config");
    let data = home.join("Game Data");
    let game = home.join("Games/Example");
    fs::create_dir_all(&game)?;
    for file in ["Native", "Native 2", "Hero's Journey"] {
        let path = game.join(file);
        fs::write(&path, b"\x7fELFstub")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    }
    let faugus = data.join("faugus-launcher");
    fs::create_dir_all(faugus.join("covers"))?;
    fs::write(faugus.join("covers/native.png"), [])?;
    fs::write(
        faugus.join("games.json"),
        r#"[
        {"title":"Example","gameid":"native","path":"$HOME/Games/Example/Native","game_arguments":"--flag"},
        {"title":"Deleted","path":"~/missing"},
        {"title":"Ignore","path":"steam://rungameid/42"},
        {"title":"Same game","path":"~/Games/Example/Native"}
    ]"#,
    )?;
    let flat = home.join(".var/app/io.github.Faugus.faugus-launcher/config/faugus-launcher");
    fs::create_dir_all(&flat)?;
    fs::write(
        flat.join("games.json"),
        r#"[{"title":"Second","path":"~/Games/Example/Native 2"}]"#,
    )?;
    let lutris = config.join("lutris/games");
    fs::create_dir_all(&lutris)?;
    fs::create_dir_all(data.join("lutris/coverart"))?;
    let hero = data.join("lutris/coverart/hero-journey.jpg");
    fs::write(&hero, [])?;
    fs::write(
        lutris.join("hero-journey-1700000000.yml"),
        "game:\n  args: --example\n  exe: 'Hero''s Journey'\n  working_dir: ~/Games/Example\n",
    )?;

    let flat = home.join(".var/app/net.lutris.Lutris/data/lutris/games");
    fs::create_dir_all(&flat)?;
    let wine = home.join("Prefix/drive_c/Games/Example Arena.exe");
    fs::create_dir_all(wine.parent().unwrap())?;
    let mut pe = [0; 68];
    pe[..2].copy_from_slice(b"MZ");
    pe[60] = 64;
    pe[64..].copy_from_slice(b"PE\0\0");
    fs::write(&wine, pe)?;
    fs::write(
        flat.join("arena-1700000000.yml"),
        "game:\n  exe: C:\\Games\\Example\n    Arena.exe\n  prefix: \"$HOME/Prefix\"\n",
    )?;

    let mut results = Results::default();
    scan_dirs(&mut results, &home, &config, &data);
    results.finish();
    let games = results.games;
    assert_eq!(games.len(), 4);
    assert_eq!(games[0].title, "arena");
    assert_eq!(games[0].store, "Lutris");
    assert_eq!(games[0].executable.as_ref(), Some(&wine));
    assert_eq!(games[1].store, "Faugus Launcher");
    assert_eq!(games[1].cover, Some(faugus.join("covers/native.png")));
    assert_eq!(games[2].title, "hero journey");
    assert_eq!(games[2].cover, Some(hero));
    assert_eq!(games[2].executable, Some(game.join("Hero's Journey")));
    assert_eq!(games[3].executable, Some(game.join("Native 2")));
    Ok(())
}

#[test]
fn discovery_skips_untrusted_paths_hooks_and_non_game_sections() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().canonicalize()?;
    let file = home.join("game.yml");
    fs::write(home.join("native"), b"\x7fELFstub")?;
    fs::set_permissions(home.join("native"), fs::Permissions::from_mode(0o700))?;
    std::os::unix::fs::symlink(home.join("native"), home.join("alias"))?;
    for data in [
        "system:\n  exe: ~/native",
        "game:\n  other:\n    exe: ~/native",
        "game:\n  exe: ~/alias",
        "game:\n  exe: ~/sub/../native",
        "game:\n  exe: !include ~/native",
        "game:\n  exe: ~/native\n  exe: ~/native",
        "game:\n  exe: ~/native --test",
        "game:\n  args: ~/native\nsystem:\n  exe: ~/native",
    ] {
        assert!(lutris_game(&home, &file, &home, data).is_none(), "{data}");
    }
    Ok(())
}
