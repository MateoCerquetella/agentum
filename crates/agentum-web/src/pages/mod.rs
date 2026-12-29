//! The pages. Each is `fn(Pane) -> AnyView` in its own module; the shell shows one or two side
//! by side. `Side` says which half of the sidebar a page belongs to.
use agentum_ui::prelude::*;

pub mod calendar;
pub mod chat;
pub mod dashboard;
mod dates;
pub mod finance;
pub mod home;
pub mod login;
pub mod mail;
pub mod meetings;
pub mod notes;
pub mod settings;
pub mod theme;
pub mod today;
pub mod whatsapp;
pub mod wiki;

/// Which pane a page is in (pages keep their own URL params; both panes share the URL).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Left,
    Right,
}

/// The sidebar's tabs: Personal (your pages, Chat among them) or Agents (threads on your machines).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Life,
    Work,
}
impl Side {
    /// Remembered as "life" or "work" (`agentum.side`).
    pub fn key(self) -> &'static str {
        match self {
            Side::Life => "life",
            Side::Work => "work",
        }
    }
    pub fn from_key(k: &str) -> Side {
        match k {
            "work" => Side::Work,
            _ => Side::Life,
        }
    }
}

#[derive(Clone, Copy)]
pub struct PageDef {
    pub id: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    pub side: Option<Side>,
    pub view: fn(Pane) -> AnyView,
    /// A plugin's page (its view doesn't take the pane).
    pub plugin: Option<fn() -> AnyView>,
}
impl PageDef {
    pub fn render(&self, pane: Pane) -> AnyView {
        let d = *self;
        let id = d.id;
        // Rebuilt only when the app is turned on or off. (Off by default, it may well be on: the
        // first time on a device, its page waits for the hub to say.)
        let off = Memo::new(move |_| crate::plugins::app_off(id));
        (move || {
            if off.get() {
                if !crate::plugins::known() {
                    return skel::text();
                }
                return view! {
                    <div class="empty col" style="gap:10px;align-items:center">
                        <span>{format!("{} is off.", d.title)}</span>
                        <button class="btn primary" on:click=move |_| navigate("plugins", Where::Replace, &[])>"Open Plugins"</button>
                    </div>
                }.into_any();
            }
            match d.plugin {
                Some(f) => f(),
                None => (d.view)(pane),
            }
        }).into_any()
    }
}
fn none(_: Pane) -> AnyView {
    ().into_any()
}
/// A plugin page's definition.
pub fn plugin_page(id: &'static str, title: &'static str, icon: &'static str, f: fn() -> AnyView) -> PageDef {
    PageDef { id, title, icon, side: Some(Side::Work), view: none, plugin: Some(f) }
}

pub const PAGES: &[PageDef] = &[
    PageDef { id: "today", title: "Today", icon: "today", side: Some(Side::Life), view: today::page, plugin: None },
    PageDef { id: "dashboard", title: "Dashboard", icon: "dashboard", side: Some(Side::Life), view: dashboard::page, plugin: None },
    PageDef { id: "mail", title: "Mail", icon: "mail", side: Some(Side::Life), view: mail::page, plugin: None },
    PageDef { id: "calendar", title: "Calendar", icon: "calendar", side: Some(Side::Life), view: calendar::page, plugin: None },
    PageDef { id: "notes", title: "Notes", icon: "notes", side: Some(Side::Life), view: notes::page, plugin: None },
    PageDef { id: "finance", title: "Finance", icon: "money", side: Some(Side::Life), view: finance::page, plugin: None },
    PageDef { id: "meetings", title: "Meetings", icon: "mic", side: Some(Side::Life), view: meetings::page, plugin: None },
    PageDef { id: "whatsapp", title: "WhatsApp", icon: "send", side: Some(Side::Life), view: whatsapp::page, plugin: None },
    PageDef { id: "wiki", title: "Wiki", icon: "book", side: Some(Side::Life), view: wiki::page, plugin: None },
    PageDef { id: "chat", title: "Chat", icon: "chat", side: Some(Side::Life), view: chat::page, plugin: None },
    PageDef { id: "home", title: "Home", icon: "house", side: Some(Side::Life), view: home::page, plugin: None },
    PageDef { id: "code", title: "Code", icon: "bot", side: Some(Side::Work), view: crate::code::page, plugin: None },
    PageDef { id: "panel", title: "Panel", icon: "panel-right", side: Some(Side::Work), view: crate::code::panel_page, plugin: None },
    PageDef { id: "plugins", title: "Plugins", icon: "puzzle", side: None, view: plugins_page, plugin: None },
    PageDef { id: "settings", title: "Settings", icon: "settings", side: None, view: settings::page, plugin: None },
];

/// The sidebar's default order of personal pages (Today opens from "Go to…", or the Dashboard's
/// sky or brief; the Secretary has its own card).
pub const NAV: &[&str] = &["dashboard", "chat", "mail", "calendar", "notes", "finance", "meetings", "whatsapp", "wiki"];

pub fn def(id: &str) -> Option<PageDef> {
    PAGES.iter().copied().find(|p| p.id == id).or_else(|| crate::plugins::page(id))
}

/// Choose which of Agentum's apps and plugins you use.
fn plugins_page(_: Pane) -> AnyView {
    view! {
        <div style="height:100%;overflow-y:auto">
            <div class="pl-wrap">
                <h2 class="pl-title">"Plugins"</h2>
                <div class="muted small pl-sub">"Turn on what you use. Off hides it and keeps its data, so you can turn it back on any time."</div>
                <settings::plugins::Plugins/>
            </div>
        </div>
    }.into_any()
}

/// A page that isn't built yet.
pub fn todo(name: &'static str) -> AnyView {
    view! { <div class="empty">{name}" is on its way."</div> }.into_any()
}
