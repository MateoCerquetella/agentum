//! The board's ideas (kept by the hub part) and the column a thread falls in, shared by both parts.
use agentum_proto::api::ThreadSummary;
use agentum_proto::{AgentKind, Attention, Ms};
use serde::{Deserialize, Deserializer, Serialize};

/// Where an idea will run: a project on a machine.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub machine: String,
    /// The project (repo root) on that machine.
    pub path: String,
}

/// A card in Ideas: work to hand to an agent, not a thread yet.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Idea {
    pub id: String,
    pub title: String,
    /// The brief for the agent.
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Place>,
    /// Where it came from ("meeting: Weekly planning").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The agent to start it with (None: Claude Code).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentKind>,
    pub created_at: Ms,
}

/// `add`'s input.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct NewIdea {
    pub title: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub project: Option<Place>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub agent: Option<AgentKind>,
}

/// `update`'s input: the fields to change (Some(None): clear it).
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Patch {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub project: Option<Option<Place>>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub source: Option<Option<String>>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub agent: Option<Option<AgentKind>>,
}

/// A field that is there, even null, is Some (null: Some(None)).
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// The most ideas the board keeps.
pub const MAX_IDEAS: usize = 500;
const TITLE_MAX: usize = 200;
const TEXT_MAX: usize = 20_000;

fn title(s: &str) -> Result<String, String> {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        return Err("Give the idea a title.".into());
    }
    Ok(t.chars().take(TITLE_MAX).collect())
}
fn text(s: &str) -> String {
    s.trim().chars().take(TEXT_MAX).collect()
}
fn source(s: Option<String>) -> Option<String> {
    s.map(|s| title(&s).unwrap_or_default()).filter(|s| !s.is_empty())
}
fn place(p: Option<Place>) -> Option<Place> {
    p.filter(|p| !p.machine.trim().is_empty() && !p.path.trim().is_empty())
}

/// Add an idea at the top.
pub fn add(list: &mut Vec<Idea>, input: NewIdea, id: String, now: Ms) -> Result<Idea, String> {
    if list.len() >= MAX_IDEAS {
        return Err(format!("The board holds {MAX_IDEAS} ideas: start or delete some first."));
    }
    let idea = Idea { id, title: title(&input.title)?, text: text(&input.text), project: place(input.project), source: source(input.source), agent: input.agent, created_at: now };
    list.insert(0, idea.clone());
    Ok(idea)
}

/// Change an idea; nothing changes if the patch is refused.
pub fn update(list: &mut [Idea], p: Patch) -> Result<Idea, String> {
    let new_title = p.title.as_deref().map(title).transpose()?;
    let i = list.iter_mut().find(|i| i.id == p.id).ok_or("That idea is gone.")?;
    if let Some(t) = new_title {
        i.title = t;
    }
    if let Some(t) = p.text {
        i.text = text(&t);
    }
    if let Some(pl) = p.project {
        i.project = place(pl);
    }
    if let Some(s) = p.source {
        i.source = source(s);
    }
    if let Some(a) = p.agent {
        i.agent = a;
    }
    Ok(i.clone())
}

pub fn delete(list: &mut Vec<Idea>, id: &str) -> Result<Idea, String> {
    let i = list.iter().position(|x| x.id == id).ok_or("That idea is gone.")?;
    Ok(list.remove(i))
}

/// What a started idea tells its agent: the title, then the brief.
pub fn brief(i: &Idea) -> String {
    if i.text.is_empty() { i.title.clone() } else { format!("{}\n\n{}", i.title, i.text) }
}

/// A project's name: the last segment of its path.
pub fn project_name(path: &str) -> &str {
    let p = path.trim_end_matches('/');
    p.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(p)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Ideas,
    NeedsYou,
    Working,
    Review,
    Done,
}

impl Column {
    pub const ALL: [Column; 5] = [Column::Ideas, Column::NeedsYou, Column::Working, Column::Review, Column::Done];
    pub fn title(self) -> &'static str {
        match self {
            Column::Ideas => "Ideas",
            Column::NeedsYou => "Needs you",
            Column::Working => "Working",
            Column::Review => "Review",
            Column::Done => "Done",
        }
    }
    /// For CSS.
    pub fn id(self) -> &'static str {
        match self {
            Column::Ideas => "ideas",
            Column::NeedsYou => "needs",
            Column::Working => "working",
            Column::Review => "review",
            Column::Done => "done",
        }
    }
}

/// How long a settled thread stays in Done.
pub const DONE_MS: Ms = 7 * 86_400_000;

/// The column a thread falls in (None: not on the board: archived, a side chat, settled long ago).
pub fn column(t: &ThreadSummary, now: Ms) -> Option<Column> {
    if t.archived || t.parent.is_some() {
        return None;
    }
    match t.attention {
        Attention::NeedsYou => Some(Column::NeedsYou),
        Attention::Working => Some(Column::Working),
        Attention::Ready => Some(Column::Review),
        Attention::Settled => (now - t.updated_at <= DONE_MS).then_some(Column::Done),
    }
}

/// The drops that mean something: an idea onto Working starts it; a Review card onto Done marks
/// it read.
pub fn can_drop(from: Column, to: Column) -> bool {
    matches!((from, to), (Column::Ideas, Column::Working) | (Column::Review, Column::Done))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_proto::{Permission, ThreadState};
    use serde_json::json;

    fn new(title: &str) -> NewIdea {
        NewIdea { title: title.into(), ..Default::default() }
    }

    #[test]
    fn adds_at_the_top_and_cleans_up() {
        let mut l = vec![];
        add(&mut l, new("first"), "a".into(), 1).unwrap();
        let input: NewIdea = serde_json::from_value(json!({
            "title": "  Fix the\nlogin  ", "text": "  It 500s.\n", "project": {"machine": "m1", "path": "/src/app"},
            "source": "meeting: Weekly planning", "agent": "codex"
        }))
        .unwrap();
        let i = add(&mut l, input, "b".into(), 2).unwrap();
        assert_eq!(l.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        assert_eq!((i.title.as_str(), i.text.as_str(), i.created_at), ("Fix the login", "It 500s.", 2));
        assert_eq!(i.project, Some(Place { machine: "m1".into(), path: "/src/app".into() }));
        assert_eq!((i.source.as_deref(), i.agent), (Some("meeting: Weekly planning"), Some(AgentKind::Codex)));
        // No title; an empty project or source is none.
        assert!(add(&mut l, new("  \n "), "c".into(), 3).is_err());
        let i = add(&mut l, NewIdea { project: Some(Place { machine: "m1".into(), path: " ".into() }), source: Some(" ".into()), ..new("x") }, "d".into(), 4).unwrap();
        assert_eq!((i.project, i.source), (None, None));
        assert_eq!(l.len(), 3);
    }

    #[test]
    fn has_a_limit() {
        let mut l = vec![];
        for n in 0..MAX_IDEAS {
            add(&mut l, new("x"), n.to_string(), 0).unwrap();
        }
        assert!(add(&mut l, new("one more"), "z".into(), 0).is_err());
    }

    #[test]
    fn updates_only_what_is_given() {
        let mut l = vec![];
        add(&mut l, NewIdea { text: "brief".into(), project: Some(Place { machine: "m".into(), path: "/p".into() }), source: Some("meeting: x".into()), ..new("old") }, "a".into(), 1).unwrap();
        let p: Patch = serde_json::from_value(json!({"id": "a", "title": "new"})).unwrap();
        let i = update(&mut l, p).unwrap();
        assert_eq!((i.title.as_str(), i.text.as_str(), i.project.is_some(), i.source.is_some()), ("new", "brief", true, true));
        // null clears.
        let p: Patch = serde_json::from_value(json!({"id": "a", "project": null, "source": null, "text": ""})).unwrap();
        let i = update(&mut l, p).unwrap();
        assert_eq!((i.project, i.source, i.text.as_str(), i.title.as_str()), (None, None, "", "new"));
        // A refused patch changes nothing.
        let p: Patch = serde_json::from_value(json!({"id": "a", "title": " ", "text": "lost"})).unwrap();
        assert!(update(&mut l, p).is_err());
        assert_eq!(l[0].text, "");
        assert!(update(&mut l, Patch { id: "gone".into(), ..Default::default() }).is_err());
        let p = Patch { id: "a".into(), agent: Some(Some(AgentKind::Codex)), ..Default::default() };
        assert_eq!(update(&mut l, p).unwrap().agent, Some(AgentKind::Codex));
        // What the web part sends reads back the same.
        let p = Patch { id: "a".into(), project: Some(None), agent: Some(Some(AgentKind::Cursor)), ..Default::default() };
        let back: Patch = serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
        assert_eq!((back.project, back.agent, back.title), (Some(None), Some(Some(AgentKind::Cursor)), None));
    }

    #[test]
    fn deletes() {
        let mut l = vec![];
        add(&mut l, new("a"), "a".into(), 1).unwrap();
        add(&mut l, new("b"), "b".into(), 2).unwrap();
        assert_eq!(delete(&mut l, "a").unwrap().title, "a");
        assert!(delete(&mut l, "a").is_err());
        assert_eq!(l.len(), 1);
    }

    #[test]
    fn briefs_and_names() {
        let mut l = vec![];
        let i = add(&mut l, new("Fix login"), "a".into(), 1).unwrap();
        assert_eq!(brief(&i), "Fix login");
        let i = update(&mut l, Patch { id: "a".into(), text: Some("It 500s.".into()), ..Default::default() }).unwrap();
        assert_eq!(brief(&i), "Fix login\n\nIt 500s.");
        assert_eq!((project_name("/src/app/"), project_name("/src/app"), project_name("app"), project_name("/")), ("app", "app", "app", ""));
    }

    fn t(attention: Attention, updated_at: Ms) -> ThreadSummary {
        ThreadSummary {
            id: "t_1".into(),
            machine: "m".into(),
            agent: AgentKind::ClaudeCode,
            model: None,
            effort: None,
            permission: Permission::Ask,
            project: "/p".into(),
            cwd: "/p".into(),
            branch: None,
            title: String::new(),
            state: ThreadState::Idle,
            attention,
            unread: false,
            pinned: false,
            archived: false,
            order: 0.0,
            section: None,
            parent: None,
            created_at: 0,
            updated_at,
            preview: String::new(),
            asking: None,
            queued: 0,
            jobs: vec![],
            usage: None,
            cost_usd: 0.0,
            last_seq: 0,
            snoozed_until: None,
            archived_at: None,
            title_set: false,
            goal: Default::default(),
        }
    }

    #[test]
    fn columns() {
        let now = 30 * 86_400_000;
        assert_eq!(column(&t(Attention::NeedsYou, 0), now), Some(Column::NeedsYou));
        assert_eq!(column(&t(Attention::Working, 0), now), Some(Column::Working));
        assert_eq!(column(&t(Attention::Ready, 0), now), Some(Column::Review));
        assert_eq!(column(&t(Attention::Settled, now - DONE_MS), now), Some(Column::Done));
        assert_eq!(column(&t(Attention::Settled, now - DONE_MS - 1), now), None);
        let mut archived = t(Attention::Ready, now);
        archived.archived = true;
        let mut side = t(Attention::Working, now);
        side.parent = Some("t_0".into());
        assert_eq!((column(&archived, now), column(&side, now)), (None, None));
        assert!(can_drop(Column::Ideas, Column::Working) && can_drop(Column::Review, Column::Done));
        assert!(!can_drop(Column::Working, Column::Done) && !can_drop(Column::Ideas, Column::Done));
        let named: Vec<(&str, &str)> = Column::ALL.iter().map(|c| (c.id(), c.title())).collect();
        assert_eq!(named, [("ideas", "Ideas"), ("needs", "Needs you"), ("working", "Working"), ("review", "Review"), ("done", "Done")]);
    }
}
