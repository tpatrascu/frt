//! Calls to the broker. They run on a thread of their own, one after the other, because the broker may
//! need a while, and no window may ever wait for that.

use std::io;
use std::sync::mpsc;
use std::thread;

use frt_ipc::{AppChannel, HandleSet, ServiceHandle};

use crate::layout::PaneNo;
use crate::service::VERSION;
use crate::shell_proto::shell::{Call, Client, Reply};
use crate::shell_proto::{
    AppInfo, Choice, Computer, GrantInfo, MemberInfo, Path, Place, Prompt, ShellAnswerReply,
    ShellPromptReply, ShellStartReply, SpaceInfo,
};

/// More installed apps than anybody has.
const MAX_APPS: usize = 1_000;
/// Rights of one app, and ways for data.
const MAX_GRANTS: usize = 1_000;
const MAX_PATHS: usize = 1_000;
const MAX_SPACES: usize = 10_000;
const MAX_MEMBERS: usize = 10_000;
/// Enough for all of them.
const STREAM_BYTES: u32 = 1024 * 1024;

pub enum Question {
    Layout,
    Apps,
    Start(u64),
    Prompt,
    Answer(u64, Choice),
    /// Of this app.
    Grants(u64),
    Paths,
    /// Answered with the grants that are left.
    Revoke {
        app: u64,
        grant: u64,
    },
    /// Answered with all apps.
    AllowAgain {
        app: u64,
        item: String,
    },
    /// Nobody needs to know what comes of it.
    Tell(Call),
    Spaces,
    Places,
    Computers,
    /// For this visit of this page.
    Members {
        pane: PaneNo,
        visit: u64,
        database: Vec<u8>,
        space: u64,
    },
    /// The same, for everything with a single answer.
    Call(PaneNo, u64, Call),
}

pub enum Answer {
    /// `None` if the broker could not say.
    Layout(Option<Vec<u8>>),
    Apps(Vec<AppInfo>),
    /// The app did not start.
    Refused(u64, String),
    /// The question that is open now.
    Prompt(Option<Box<Prompt>>),
    Said(Said),
    /// Of this app. `None` if the broker could not say.
    Grants(u64, Option<Vec<GrantInfo>>),
    /// And whether these are all.
    Paths(Vec<Path>, bool),
    Spaces(Vec<SpaceInfo>),
    Places(Vec<Place>),
    Computers(Vec<Computer>),
    Members(PaneNo, u64, Option<Vec<MemberInfo>>),
    Reply(PaneNo, u64, Option<Box<Reply>>),
}

/// What comes of an answer to a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    /// It counts, or nobody asks anymore.
    Done,
    /// It does not count, and the question is still open.
    Again,
}

/// The thread ends when this is dropped, or the broker is gone.
pub struct Broker {
    questions: mpsc::Sender<Question>,
    answers: mpsc::Receiver<Answer>,
}

impl Broker {
    pub fn new(channel: AppChannel, wake: ServiceHandle) -> io::Result<Self> {
        let (questions, next) = mpsc::channel();
        let (say, answers) = mpsc::channel();
        thread::Builder::new()
            .name("frt-shell-ask".into())
            .spawn(move || {
                for question in next {
                    if let Some(answer) = ask(&channel, question) {
                        if say.send(answer).is_err() {
                            return;
                        }
                        wake.wake();
                    }
                }
            })?;
        Ok(Self { questions, answers })
    }

    pub fn ask(&self, question: Question) {
        _ = self.questions.send(question);
    }

    pub fn tell(&self, call: Call) {
        self.ask(Question::Tell(call));
    }

    pub fn answer(&self) -> Option<Answer> {
        self.answers.try_recv().ok()
    }
}

/// The items of a stream, and whether these are all.
macro_rules! all {
    ($stream:expr, $max:expr) => {{
        let mut items = Vec::new();
        let mut is_complete = false;
        if let Ok(mut stream) = $stream {
            while items.len() < $max {
                match stream.next_item() {
                    Ok(Some(item)) => items.push(item),
                    end => {
                        is_complete = matches!(end, Ok(None));
                        break;
                    }
                }
            }
        }
        (items, is_complete)
    }};
}

fn grants(client: &Client<AppChannel>, app: u64) -> Answer {
    let (grants, is_complete) = all!(client.grants(app, STREAM_BYTES), MAX_GRANTS);
    Answer::Grants(app, is_complete.then_some(grants))
}

fn ask(channel: &AppChannel, question: Question) -> Option<Answer> {
    let client = Client::new(channel.clone());
    match question {
        Question::Layout => Some(Answer::Layout(client.layout().ok())),
        Question::Apps => Some(Answer::Apps(all!(client.apps(STREAM_BYTES), MAX_APPS).0)),
        Question::Prompt => Some(Answer::Prompt(match client.prompt() {
            Ok(ShellPromptReply::Open { prompt }) => Some(Box::new(prompt)),
            _ => None,
        })),
        Question::Answer(number, choice) => {
            Some(Answer::Said(match client.answer(number, choice) {
                Ok(ShellAnswerReply::Ok | ShellAnswerReply::Gone) => Said::Done,
                Ok(ShellAnswerReply::TooEarly) | Err(_) => Said::Again,
            }))
        }
        Question::Grants(app) => Some(grants(&client, app)),
        Question::Paths => {
            let (paths, is_complete) = all!(client.paths(STREAM_BYTES), MAX_PATHS);
            Some(Answer::Paths(paths, is_complete))
        }
        Question::Revoke { app, grant } => {
            // Whatever comes of it, the page then shows what is true.
            _ = client.revoke(grant);
            Some(grants(&client, app))
        }
        Question::AllowAgain { app, item } => {
            _ = client.allow_again(app, item);
            ask(channel, Question::Apps)
        }
        Question::Start(app) => match client.start(app) {
            Ok(ShellStartReply::Ok) => None,
            Ok(ShellStartReply::Refused { reason }) => Some(Answer::Refused(app, reason)),
            Err(_) => Some(Answer::Refused(app, "the broker does not answer".into())),
        },
        Question::Tell(call) => {
            _ = call_for(channel, &call);
            None
        }
        Question::Spaces => Some(Answer::Spaces(
            all!(client.spaces(STREAM_BYTES), MAX_SPACES).0,
        )),
        Question::Places => Some(Answer::Places(
            all!(client.places(STREAM_BYTES), MAX_SPACES).0,
        )),
        Question::Computers => Some(Answer::Computers(
            all!(client.computers(STREAM_BYTES), MAX_SPACES).0,
        )),
        Question::Members {
            pane,
            visit,
            database,
            space,
        } => {
            let members = client.members(database, space, STREAM_BYTES);
            let (members, is_complete) = all!(members, MAX_MEMBERS);
            Some(Answer::Members(pane, visit, is_complete.then_some(members)))
        }
        Question::Call(pane, visit, call) => {
            let reply = call_for(channel, &call).map(Box::new);
            Some(Answer::Reply(pane, visit, reply))
        }
    }
}

/// `None` if the broker has no answer.
fn call_for(channel: &AppChannel, call: &Call) -> Option<Reply> {
    let (method, payload, _) = call.encode(VERSION).ok()?;
    let sent = channel.start_unary(method, payload, HandleSet::new());
    let (payload, handles) = sent.ok()?.wait().ok()?;
    Reply::decode(VERSION, method, &payload, handles).ok()
}
