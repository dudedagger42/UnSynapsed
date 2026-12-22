//! A port's profile stores the preset, not a running program. Start each
//! temporary effect from verified output geometry. A controller streams
//! all rows in one frame so mixing presets must preserve every active row.
use super::*;
use crate::catalog::{hanbo, presets, speakers::v2, strips};
use crate::product::Preference;
use anyhow::{Context, bail};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Live {
    pub screen: Option<Area>,
    pub random: bool,
}
#[derive(Clone, Copy, Default, Debug, PartialOrd, Ord, PartialEq, Eq)]
pub struct Area(pub [u8; 4]);
pub const SIZE_KEYS: [&str; 4] = ["Left", "Top", "Right", "Bottom"];
pub fn handles(pid: u16) -> bool {
    strips::spec(pid).is_some() || pid == hanbo::PID || v2::lighting(pid)
}
impl Area {
    pub fn rect(self, width: u32, height: u32) -> Result<[u32; 4]> {
        let [x, y, r, b] = self.0;
        ensure!(
            x < r
                && y < b
                && r <= 100
                && b <= 100
                && width > 0
                && height > 0
                && width <= 32767
                && height <= 32767,
            "Choose a screen region with a positive width and height."
        );
        let left = u32::from(x) * width / 100;
        let top = u32::from(y) * height / 100;
        Ok([
            left,
            top,
            (u32::from(r) * width).div_ceil(100) - left,
            (u32::from(b) * height).div_ceil(100) - top,
        ])
    }
}
const DURATION: u32 = 120000;
fn layer<'a>(target: Output, get: impl Fn(&str) -> Option<&'a Preference>) -> Result<Layer> {
    let text = |k| {
        if let Some(Preference::Choice(v)) = get(k) {
            v.as_str()
        } else {
            ""
        }
    };
    let number = |k, def| match get(k) {
        Some(Preference::Number(i)) => *i,
        _ => def,
    };
    let rgb = |k| {
        if let Some(Preference::Color(v)) = get(k) {
            Some(*v)
        } else {
            None
        }
    };
    let effect = text("Quick Effect");
    let ambient = effect == "Ambient";
    let direction = number("Wave Direction", 2);
    let kind = match effect {
        "Static" | "Ambient" => Kind::Static,
        "Breathing" => Kind::Breathing,
        "Spectrum Cycling" => Kind::Spectrum,
        "Wave" if matches!(direction, 7 | 8 | 11 | 12) => Kind::Wheel,
        "Wave" => Kind::Wave,
        "Starlight" => Kind::Starlight,
        "Tidal" => Kind::Tidal,
        "Audio Meter" => Kind::Audio,
        "Fire" => Kind::Fire,
        "" => bail!("Choose an effect."),
        _ => bail!("Unsupported port effect “{effect}”."),
    };
    let random =
        matches!(kind, Kind::Breathing | Kind::Starlight) && text("Color Mode") == "Random";
    let screen = if ambient {
        let [l, t, r, b] = SIZE_KEYS;
        let rect = [number(l, 0), number(t, 0), number(r, 100), number(b, 100)];
        ensure!(
            rect.iter().all(|v| (0..=100).contains(v)),
            "Choose a screen region within the display."
        );
        let a = Area(rect.map(|v| v as u8));
        a.rect(100, 100)?;
        Some(a)
    } else {
        None
    };
    let mut layer = Layer::new(kind, DURATION);
    layer.name = effect.into();
    layer.target = Some(target);
    layer.quick = Some(Live { screen, random });
    if !random && !ambient && matches!(kind, Kind::Static | Kind::Breathing | Kind::Starlight) {
        let a = rgb("Color").context("Choose a color.")?;
        let b = if text("Color Mode") == "Two colors" {
            rgb("Second Color").context("Choose a second color.")?
        } else {
            a
        };
        layer.stops = BTreeMap::from([(0, a), (500, b), (1000, a)]);
    }
    if kind == Kind::Audio {
        let a = rgb("Color").unwrap_or([0, 255, 0]);
        layer.stops = BTreeMap::from([(0, a), (1000, a)]);
        layer.motion.gain = number("Color boost", 100).clamp(1, 200) as u16;
    }
    if kind == Kind::Tidal {
        let a = rgb("Color").unwrap_or([0, 255, 255]);
        layer.stops = BTreeMap::from([
            (0, a),
            (500, rgb("Second Color").unwrap_or([0, 0, 255])),
            (1000, a),
        ]);
    }
    layer.motion.period = Some(match kind {
        Kind::Wave | Kind::Wheel => match number("Wave Rate", 33) {
            75 => 10000,
            55 => 6000,
            40 => 4000,
            25 => 2500,
            15 | 16 => 1500,
            _ => 4000,
        },
        Kind::Starlight => match number("Duration", 2) {
            1 => 3000,
            3 => 10000,
            _ => 6000,
        },
        Kind::Breathing | Kind::Spectrum => match number(
            if kind == Kind::Breathing {
                "Breathing Speed"
            } else {
                "Spectrum Speed"
            },
            0,
        ) {
            1 => 2000,
            2 => 4000,
            3 => 8000,
            _ if kind == Kind::Spectrum => 12000,
            _ => 4000,
        },
        _ => 4000,
    });
    if matches!(kind, Kind::Wave | Kind::Wheel) {
        layer.reverse = matches!(direction, 1 | 6 | 7 | 12);
        layer.angle = match direction {
            3 => 270,
            4 => 90,
            _ => 0,
        };
        layer.motion.split = matches!(direction, 5 | 6);
    }
    Ok(layer)
}
pub fn make<'a>(
    pid: u16,
    ids: &[u8],
    map: Option<&layout::Layout>,
    get: impl Fn(&str) -> Option<&'a Preference>,
) -> Result<Program> {
    ensure!(handles(pid), "Choose a compatible lighting device.");
    let linked =
        get(&presets::port_key(None, presets::LINK_PORTS)) != Some(&Preference::Toggle(false));
    let output = Output::Product(pid);
    let mut timeline = Timeline {
        level: 100,
        length: DURATION,
        layers: Vec::new(),
        ..Default::default()
    };
    for &id in ids {
        let cells = map.map(|m| {
            m.visible()
                .filter(|c| c.region == id)
                .map(|c| c.id)
                .collect::<BTreeSet<_>>()
        });
        if cells.as_ref().is_some_and(BTreeSet::is_empty) {
            continue;
        }
        let zone =
            (!linked && get(&presets::port_key(Some(id), "Quick Effect")).is_some()).then_some(id);
        let mut l = layer(output, |k| get(&presets::port_key(zone, k)))?;
        if let Some(cells) = cells {
            l.pixels = Some(layout::Selection { layout: 0, cells });
        } else {
            l.mask.insert(id);
        }
        timeline.layers.push(l);
    }
    ensure!(
        !timeline.layers.is_empty(),
        "Choose a connected lighting zone."
    );
    timeline.validate()?;
    Ok(Program::Layers(timeline))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn temporary_per_port_program_does_not_change_studio_files() -> Result<()> {
        let pid = strips::WIRELESS;
        let layout = strips::Wiring::default().layout(
            pid,
            Some(&strips::Ports {
                physical: [40, 20, 0, 0, 0, 0],
                configured: [0; 6],
            }),
        )?;
        let p = BTreeMap::from([
            (
                presets::port_key(None, presets::LINK_PORTS),
                Preference::Toggle(false),
            ),
            (
                presets::port_key(None, "Quick Effect"),
                Preference::Choice("Spectrum Cycling".into()),
            ),
            (
                presets::port_key(Some(26), "Quick Effect"),
                Preference::Choice("Static".into()),
            ),
            (
                presets::port_key(Some(26), "Color"),
                Preference::Color([4, 7, 2]),
            ),
            (
                presets::port_key(Some(27), "Quick Effect"),
                Preference::Choice("Ambient".into()),
            ),
        ]);
        let Program::Layers(t) = make(pid, &[26, 27, 28], Some(&layout), |k| p.get(k))? else {
            unreachable!()
        };
        assert_eq!(t.layers.len(), 2);
        assert_eq!(t.pixel(0, 26, &layout, &layout.cells[0], 0.)?, [4, 7, 2]);
        assert_eq!(
            t.layers[1].quick.unwrap().screen,
            Some(Area([0, 0, 100, 100]))
        );
        let restored: Timeline = serde_json::from_value(serde_json::to_value(t)?)?;
        assert!(restored.layers.iter().all(|l| l.quick.is_none()));
        Ok(())
    }
    #[test]
    fn screen_bounds_do_not_sample_outside_the_selected_rectangle() -> Result<()> {
        assert_eq!(
            Area([25, 50, 75, 100]).rect(2560, 1440)?,
            [640, 720, 1280, 720]
        );
        assert!(Area([75, 25, 75, 100]).rect(3840, 2160).is_err());
        assert!(Area([0, 25, 120, 100]).rect(3840, 2160).is_err());
        Ok(())
    }
}
