//! A machine's icon: the one you picked in Settings → Machines, or none, else a planet. One named
//! after a planet ("jupiter", "mars-box") gets that one; any other name always gets the same one.
use crate::icons::Icon;
use leptos::prelude::*;
use std::collections::HashMap;

/// The planets by the name a pick is saved under.
pub const PLANETS: [(&str, Kind); 9] = [
    ("mercury", Kind::Mercury),
    ("venus", Kind::Venus),
    ("earth", Kind::Earth),
    ("mars", Kind::Mars),
    ("jupiter", Kind::Jupiter),
    ("saturn", Kind::Saturn),
    ("uranus", Kind::Uranus),
    ("neptune", Kind::Neptune),
    ("pluto", Kind::Pluto),
];

/// The pick that shows no icon.
pub const NONE: &str = "none";

thread_local! {
    /// The icon picked per machine (hub settings ui.machine_icons): a planet's name, an [`Icon`]'s
    /// or [`NONE`].
    static PICKED: RwSignal<HashMap<String, String>> = crate::global(HashMap::new());
}

/// app.rs hands over the hub's settings.
pub fn set_icons(v: &serde_json::Value) {
    let new: HashMap<String, String> = serde_json::from_value(v.clone()).unwrap_or_default();
    PICKED.with(|p| if p.with_untracked(|old| *old != new) { p.set(new) });
}

/// The icon picked for a machine (live); None: automatic.
pub fn picked(machine: &str) -> Option<String> {
    PICKED.with(|p| p.with(|m| m.get(machine).cloned()))
}

/// Pick a machine's icon ("" for automatic): shown at once, the hub tells every page.
pub fn pick(machine: String, icon: String) {
    PICKED.with(|p| p.update(|m| {
        if icon.is_empty() { m.remove(&machine); } else { m.insert(machine.clone(), icon.clone()); }
    }));
    leptos::task::spawn_local(async move {
        if let Err(e) = crate::api::api_put::<serde_json::Value>("/settings/machine-icon", &serde_json::json!({"machine": machine, "icon": icon})).await {
            crate::ui::toast_bad(e.message);
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Mercury,
    Venus,
    Earth,
    Mars,
    Jupiter,
    Saturn,
    Uranus,
    Neptune,
    Pluto,
}

/// What a machine's name has to contain (in English or Spanish) to be that planet.
const NAMES: [(&str, Kind); 14] = [
    ("mercur", Kind::Mercury),
    ("venus", Kind::Venus),
    ("earth", Kind::Earth),
    ("tierra", Kind::Earth),
    ("mars", Kind::Mars),
    ("marte", Kind::Mars),
    ("jupiter", Kind::Jupiter),
    ("júpiter", Kind::Jupiter),
    ("saturn", Kind::Saturn),
    ("uranus", Kind::Uranus),
    ("urano", Kind::Uranus),
    ("neptun", Kind::Neptune),
    ("pluto", Kind::Pluto),
    ("plutón", Kind::Pluto),
];

/// The planets for names that aren't one: those least used as a machine's own name.
const OTHERS: [Kind; 6] = [Kind::Earth, Kind::Saturn, Kind::Neptune, Kind::Venus, Kind::Uranus, Kind::Pluto];

pub fn planet_of(machine: &str) -> Kind {
    let name = machine.to_lowercase();
    NAMES.iter().find(|(n, _)| name.contains(n)).map(|(_, k)| *k).unwrap_or_else(|| {
        // FNV-1a, as the project badges' colours.
        let h = name.bytes().fold(0x811c9dc5_u32, |h, b| (h ^ b as u32).wrapping_mul(0x01000193));
        OTHERS[h as usize % OTHERS.len()]
    })
}

/// The planet's shapes on a 24px grid, back to front: a path and its colour.
fn shapes(k: Kind) -> &'static [(&'static str, &'static str)] {
    const DISC: &str = "M12 2.5a9.5 9.5 0 1 1 0 19 9.5 9.5 0 0 1 0-19z";
    match k {
        Kind::Mercury => &[
            (DISC, "#a8a29a"),
            ("M8.6 6.2a2.5 2.5 0 1 1 0 5 2.5 2.5 0 0 1 0-5zM15.4 11.4a3 3 0 1 1 0 6 3 3 0 0 1 0-6zM8.4 14.6a1.6 1.6 0 1 1 0 3.2 1.6 1.6 0 0 1 0-3.2zM15.2 5.6a1.3 1.3 0 1 1 0 2.6 1.3 1.3 0 0 1 0-2.6z", "#7f7a73"),
        ],
        Kind::Venus => &[
            (DISC, "#e8c27c"),
            ("M3.7 7.4C8 9.4 13 5.6 19.3 6A9.5 9.5 0 0 1 21 9c-6-1.4-12 2.6-18.4 1.2a9.5 9.5 0 0 1 1.1-2.8z", "#f6e0b0"),
            ("M2.7 14c6 2 12-2.4 18.7-.8a9.5 9.5 0 0 1-1.3 3.6c-5.6-1.2-10.6 2-15.9.5A9.5 9.5 0 0 1 2.7 14z", "#cf9a4c"),
        ],
        Kind::Earth => &[
            (DISC, "#3f86cf"),
            ("M5.3 5.3C7.5 3 10.4 2.4 12.4 2.5c1 1.6-.4 2.6-1.6 3.2-.8 1.6.6 2.4-.6 3.8-1.4 1.4-3.2.6-3.8 2.2-.6 1.4-2.2 1-3.9.3a9.5 9.5 0 0 1 2.8-6.7z", "#58b368"),
            ("M14.2 10.2c1.8-1.4 4.6-.8 7.2 1a9.5 9.5 0 0 1-3.6 8.3c-1.8.5-2.2-1.3-2-2.9.2-1.7-2.9-1.5-2.9-3.5 0-1.2.5-2.2 1.3-2.9z", "#58b368"),
        ],
        Kind::Mars => &[
            (DISC, "#cf6340"),
            ("M3.4 9.6c3-1.3 5 .7 7.6.2 2.4-.5 3.4 1.3 2.2 2.9-1.4 1.8-4 .8-5.8 1.8-1.7 1-3.6.6-4.7-.5a9.5 9.5 0 0 1 .7-4.4zM15 15.3c1.7-1 3.6-.6 5.3.9a9.5 9.5 0 0 1-3.5 4c-1.5-.4-3.4-3.7-1.8-4.9z", "#a4452a"),
            ("M8.3 3.3a9.5 9.5 0 0 1 7.4 0c-1.5 2-5.9 2-7.4 0z", "#f7e9df"),
        ],
        Kind::Jupiter => &[
            (DISC, "#ecd3ae"),
            ("M4.3 6.4h15.4a9.5 9.5 0 0 1 1.5 3.2H2.8a9.5 9.5 0 0 1 1.5-3.2z", "#b9794f"),
            ("M2.5 12.3h19a9.5 9.5 0 0 1-.6 3.1H3.1a9.5 9.5 0 0 1-.6-3.1z", "#c98d5f"),
            ("M5.1 18.5h13.8a9.5 9.5 0 0 1-2.2 1.8H7.3a9.5 9.5 0 0 1-2.2-1.8z", "#b9794f"),
            ("M15.3 11.7c1.9 0 3.3.9 3.3 2.2s-1.4 2.2-3.3 2.2-3.3-.9-3.3-2.2 1.4-2.2 3.3-2.2z", "#b23f27"),
        ],
        // The ring's far half, the globe, then its near half.
        Kind::Saturn => &[
            ("M1.2 16.6C-.6 13 5.2 8.3 12 6.3c5.4-1.6 9.8-1.3 10.8 1.1l-2 .8c-.8-1.5-4-1.4-8.2-.1-5.6 1.7-10 5-9.4 7.5z", "#a98a52"),
            ("M12 5.2a6.8 6.8 0 1 1 0 13.6 6.8 6.8 0 0 1 0-13.6z", "#e6c987"),
            ("M5.3 10.9 18 7.5a6.8 6.8 0 0 1 .8 3.7L6.1 15.4a6.8 6.8 0 0 1-.8-4.5z", "#cfa960"),
            ("M22.8 7.4c1.8 3.6-4 8.3-10.8 10.3-5.4 1.6-9.8 1.3-10.8-1.1l2-1c.8 1.7 4 1.6 8.2.3 5.6-1.7 10-5.2 9.4-7.7z", "#c9a765"),
        ],
        Kind::Uranus => &[
            ("M12 4a8 8 0 1 1 0 16 8 8 0 0 1 0-16z", "#9adfe2"),
            ("M4.7 8.7h14.6a8 8 0 0 1 .7 2.6H4a8 8 0 0 1 .7-2.6z", "#c4f0f0"),
            ("M9.3.6C14.6 3.4 17.2 17.2 14.1 23.4 14.4 16.8 12.8 6.6 9.3.6z", "#5fa9b3"),
        ],
        Kind::Neptune => &[
            (DISC, "#4569d8"),
            ("M3.3 8.2c5 1.4 10.4-1.3 17 .2a9.5 9.5 0 0 1 1 2.3c-6.2-1.2-12 1.5-18.7.1a9.5 9.5 0 0 1 .7-2.6z", "#7f9df5"),
            ("M9.3 13.3c2 0 3.5.8 3.5 1.9s-1.5 1.9-3.5 1.9-3.5-.8-3.5-1.9 1.5-1.9 3.5-1.9z", "#2b469f"),
        ],
        Kind::Pluto => &[
            (DISC, "#c2a68b"),
            ("M4.2 6.6C6 5 8.6 5.4 9 7.4c.3 1.9-2.3 2.6-3.5 4.2-.7 1-1.9 1.4-2.9 1.2a9.5 9.5 0 0 1 1.6-6.2z", "#94725a"),
            ("M13.9 19.2c-3-1.7-4.9-3.7-4.5-6 .4-2 2.9-2.5 4.2-.9 1.7-1.4 4.3-.6 4.3 1.6 0 2.1-1.7 3.9-4 5.3z", "#f5ead9"),
        ],
    }
}

/// A planet by its name, else the [`Icon`] of that name.
pub fn mark(name: &str, size: u32, class: Signal<String>) -> AnyView {
    match PLANETS.iter().find(|(n, _)| *n == name) {
        Some((_, k)) => planet(*k, size, class),
        None => view! { <Icon name=name.to_string() size=size class=class/> }.into_any(),
    }
}

fn planet(k: Kind, size: u32, class: Signal<String>) -> AnyView {
    view! {
        <svg class=class width=size height=size viewBox="0 0 24 24" aria-hidden="true">
            {shapes(k).iter().map(|&(d, fill)| view! { <path d=d fill=fill/> }).collect_view()}
        </svg>
    }
    .into_any()
}

/// The machine's icon: the picked one (or none), else its planet. `off`: the machine isn't
/// connected (drawn grey).
#[component]
pub fn Planet(#[prop(into)] machine: String, #[prop(optional)] size: Option<u32>, #[prop(optional, into)] off: Signal<bool>) -> impl IntoView {
    let s = size.unwrap_or(14);
    let class = Signal::derive(move || if off.get() { "planet off".to_string() } else { "planet".to_string() });
    move || match picked(&machine).as_deref() {
        Some(NONE) => None,
        Some(icon) => Some(mark(icon, s, class)),
        None => Some(planet(planet_of(&machine), s, class)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_named_after_a_planet_is_that_planet() {
        for (name, kind) in [("jupiter", Kind::Jupiter), ("Mars-Box", Kind::Mars), ("mercury.lan", Kind::Mercury), ("marte", Kind::Mars), ("Plutón", Kind::Pluto)] {
            assert_eq!(planet_of(name), kind, "{name}");
        }
    }

    #[test]
    fn a_planets_pick_is_that_planet() {
        for (name, kind) in PLANETS {
            assert_eq!(planet_of(name), kind, "{name}");
        }
    }

    #[test]
    fn any_other_name_keeps_one_planet_and_names_differ() {
        assert_eq!(planet_of("laptop"), planet_of("Laptop"));
        let mut seen: Vec<Kind> = vec![];
        for n in ["laptop", "workbox", "mac", "desktop", "pi", "server"] {
            let k = planet_of(n);
            assert!(OTHERS.contains(&k));
            if !seen.contains(&k) {
                seen.push(k);
            }
        }
        assert!(seen.len() >= 3, "{seen:?}");
    }
}
