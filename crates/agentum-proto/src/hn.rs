//! A Hacker News story as the Dashboard reads it (GET /api/hn/{id}).
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Story {
    pub id: i64,
    pub by: String,
    pub title: String,
    /// The article; None for an Ask HN and the like.
    pub url: Option<String>,
    pub score: i64,
    /// Unix seconds.
    pub time: i64,
    /// The article's own picture and summary (og:image, og:description).
    pub image: Option<String>,
    pub about: Option<String>,
    /// The post's own text, as safe HTML.
    pub html: String,
    /// How many comments Hacker News counts; `comments` has the first few hundred, best first.
    pub total: i64,
    pub comments: Vec<Comment>,
    /// Your model's words on it, once written: the line under its title, what the article says,
    /// and what its readers do.
    pub gist: Option<String>,
    pub points: Vec<String>,
    pub talk: Vec<Said>,
}

/// Something the readers say, and the comments that say it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Said {
    pub line: String,
    pub ids: Vec<i64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Comment {
    pub id: i64,
    pub by: String,
    pub time: i64,
    /// Safe HTML.
    pub html: String,
    pub replies: Vec<Comment>,
}

impl Comment {
    /// Every reply under it, at any depth.
    pub fn count(&self) -> usize {
        self.replies.iter().map(|r| 1 + r.count()).sum()
    }
}
