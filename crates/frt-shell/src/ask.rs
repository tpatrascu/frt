//! Calls to the broker. They run on a thread of their own, one after the other, because the broker may
//! need a while, and no window may ever wait for that.

use std::io;
use std::sync::mpsc;
use std::thread;

use frt_ipc::{AppChannel, HandleSet, ServiceHandle};

use crate::service::VERSION;
use crate::shell_proto::shell::{Call, Client};
use crate::shell_proto::{AppInfo, ShellStartReply};

/// More installed apps than anybody has.
const MAX_APPS: usize = 1_000;
/// Enough for all of them.
const APPS_BYTES: u32 = 1024 * 1024;

pub enum Question {
    Layout,
    Apps,
    Start(u64),
    /// Nobody needs to know what comes of it.
    Tell(Call),
}

pub enum Answer {
    /// `None` if the broker could not say.
    Layout(Option<Vec<u8>>),
    Apps(Vec<AppInfo>),
    /// The app did not start.
    Refused(u64, String),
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

fn ask(channel: &AppChannel, question: Question) -> Option<Answer> {
    let client = Client::new(channel.clone());
    match question {
        Question::Layout => Some(Answer::Layout(client.layout().ok())),
        Question::Apps => {
            let mut apps = Vec::new();
            if let Ok(mut stream) = client.apps(APPS_BYTES) {
                while apps.len() < MAX_APPS
                    && let Ok(Some(app)) = stream.next_item()
                {
                    apps.push(app);
                }
            }
            Some(Answer::Apps(apps))
        }
        Question::Start(app) => match client.start(app) {
            Ok(ShellStartReply::Ok) => None,
            Ok(ShellStartReply::Refused { reason }) => Some(Answer::Refused(app, reason)),
            Err(_) => Some(Answer::Refused(app, "the broker does not answer".into())),
        },
        Question::Tell(call) => {
            if let Ok((method, payload, _)) = call.encode(VERSION) {
                let sent = channel.start_unary(method, payload, HandleSet::new());
                _ = sent.map(|call| call.wait());
            }
            None
        }
    }
}
