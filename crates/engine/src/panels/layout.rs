//! Measured card layout from local product pages. Layout metadata controls
//! what can be displayed. USB access still requires an independent control.
use std::collections::BTreeMap;
use std::sync::LazyLock;

#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Plan {
    pub models: Vec<u16>,
    pub tab: String,
    pub left: Vec<String>,
    pub right: Vec<String>,
    pub wide: Vec<String>,
    pub center: Vec<String>,
    pub switches: Vec<String>,
}
pub static CARDS: LazyLock<Vec<Plan>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../devices/panel-layouts.json"))
        .expect("Invalid device card layout")
});
static INDEX: LazyLock<BTreeMap<u16, Vec<&'static Plan>>> = LazyLock::new(|| {
    let mut index = BTreeMap::<u16, Vec<_>>::new();
    for plan in CARDS.iter() {
        for &model in &plan.models {
            index.entry(model).or_default().push(plan);
        }
    }
    index
});
pub fn plan(model: u16, tab: &str) -> Option<&'static Plan> {
    INDEX
        .get(&model)?
        .iter()
        .find(|p| p.tab.eq_ignore_ascii_case(tab))
        .copied()
}

impl Plan {
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.wide
            .iter()
            .chain(&self.center)
            .chain(&self.left)
            .chain(&self.right)
            .map(String::as_str)
    }
}
