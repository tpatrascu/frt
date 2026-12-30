//! The question of the broker in a window: where it appears, and what the user does with it.
//!
//! No app hears anything of the pointer or the keyboard in this window meanwhile.

use crate::ask::{Question as Ask, Said};
use crate::chrome::Spot;
use crate::keys::Key;
use crate::layout::{BAR, Place, WindowNo};
use crate::prompt::{Control, Question};
use crate::service::Service;
use crate::shell_proto::{Choice, Prompt};

pub(crate) struct Asked {
    pub question: Question,
    /// `None` until there is one.
    pub window: Option<WindowNo>,
}

impl Service {
    /// The window in which the user is asked something.
    pub(crate) fn asks_in(&self) -> Option<WindowNo> {
        self.asked.as_ref()?.window
    }

    /// The broker says which question is open. It stays the same until it is answered or gone.
    pub(crate) fn on_prompt(&mut self, prompt: Option<Prompt>) {
        // This one was answered while the broker still thought that it is open.
        let prompt = prompt.filter(|prompt| self.answered != Some(prompt.number));
        if self.asked.as_ref().map(|asked| &asked.question.prompt) == prompt.as_ref() {
            return;
        }
        self.asked = prompt.map(|prompt| Asked {
            question: Question::new(prompt, self.typing.has_keys()),
            window: None,
        });
        // Whatever the user was about to press, it was not this.
        for screen in self.screens.values_mut() {
            screen.press = None;
        }
    }

    /// Bring the question to a window, and take everything away that belongs to an app there.
    pub(crate) fn place_prompt(&mut self) {
        let Some(asked) = &self.asked else { return };
        let is_there = |window: &WindowNo| self.layout.window(*window).is_some();
        if asked.window.as_ref().is_some_and(is_there) {
            return;
        }
        if self.layout.windows().is_empty() {
            // The user can only be asked in a window.
            self.open_page(Place::NewWindow);
        }
        let launch = self.asked.as_ref().and_then(|it| it.question.prompt.launch);
        let mut panes = self.panes.iter();
        let pane = panes.find(|(_, open)| Some(open.launch) == launch);
        let window = pane.and_then(|(pane, _)| self.layout.find(*pane));
        let window = window.map(|it| it.0).or(self.layout.current());
        let Some(window) = window.or(self.layout.windows().keys().next().copied()) else {
            return;
        };
        // In fullscreen, there is nothing that an app could not imitate.
        self.layout.leave_fullscreen(window);
        self.let_buttons_go(window);
        self.drag = None;
        self.stop_carrying();
        if let Some(asked) = &mut self.asked {
            asked.window = Some(window);
            asked.question.begin_again();
        }
    }

    /// What is at this place, if the user is asked something in this window.
    pub(crate) fn prompt_spot(&self, window: WindowNo, at: (f64, f64)) -> Option<Spot> {
        let asked = self.asked.as_ref()?;
        let is_below = asked.window == Some(window) && at.1 >= f64::from(BAR);
        is_below.then(|| Spot::Prompt(asked.question.control_at(at)))
    }

    /// Whether a click there does something. What counts is when the user has done it, and not when we
    /// hear of it.
    pub(crate) fn takes_press(&self, control: Control) -> bool {
        let asked = self.asked.as_ref();
        asked.is_some_and(|it| it.question.is_active(control, self.heard_since))
    }

    pub(crate) fn press_prompt(&mut self, control: Control) {
        let now = self.heard_since;
        let asked = self.asked.as_mut();
        if let Some(choice) = asked.and_then(|it| it.question.press(control, now)) {
            self.answer_prompt(choice);
        }
    }

    pub(crate) fn key_in_prompt(&mut self, key: &Key, shift: bool) {
        let now = self.heard_since;
        let asked = self.asked.as_mut();
        if let Some(choice) = asked.and_then(|it| it.question.key(&key.name, shift, now)) {
            self.answer_prompt(choice);
        }
    }

    fn answer_prompt(&mut self, choice: Choice) {
        if let Some(asked) = self.asked.take() {
            let number = asked.question.prompt.number;
            self.answered = Some(number);
            self.broker.ask(Ask::Answer(number, choice));
        }
    }

    pub(crate) fn on_said(&mut self, said: Said) {
        if said == Said::Again {
            // The question is still open, so the user gets it once more.
            self.answered = None;
        }
        self.broker.ask(Ask::Prompt);
    }

    /// The user closes the window with the question, which is neither yes nor no.
    pub(crate) fn close_prompt_in(&mut self, window: WindowNo) {
        if self.asks_in() == Some(window) {
            self.answer_prompt(Choice::Close);
        }
    }
}
