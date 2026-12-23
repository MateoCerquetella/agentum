//! The hub's own modules over HTTP, against an in-memory hub (`kit`). Every person, mail,
//! meeting and message here is made up; models and outside servers are fakes on localhost.
pub(crate) mod kit;

mod accounts;

mod auth;
mod hub;
mod meetings;
mod notes;
mod passkey;
mod plugins;
mod settings;
mod gists;
mod widgets;
mod wiki;
mod recall;
mod voices;
