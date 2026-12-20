use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use minicore_host_protocol::{SessionOverrides, SessionRef};
use ratatui::{Terminal, backend::TestBackend};
use tokio::sync::mpsc;

use crate::app::{Action, App, Msg, tasks};
use crate::testing::{ModelCall, NativeHost, real_bounded};

pub struct Harness {
    pub app: App,
    pub native: NativeHost,
    pub messages: mpsc::Receiver<Msg>,
}

impl Harness {
    pub async fn opened() -> Self {
        let native = real_bounded(NativeHost::new()).await;
        Self::from_native(native).await
    }

    pub async fn with_agent_tool() -> Self {
        Self::from_native(NativeHost::with_agent_tool().await).await
    }

    pub async fn with_persistent_agent_tool(directory: &std::path::Path) -> Self {
        Self::from_native(NativeHost::with_agent_tool_persistent(directory).await).await
    }

    pub async fn from_native(native: NativeHost) -> Self {
        let (tx, messages) = mpsc::channel(tasks::MESSAGE_CAPACITY);
        let app = App::new(native.client.clone(), tx.clone(), std::env::temp_dir());
        tasks::bootstrap(
            native.client.clone(),
            tx,
            Some(native.target.agent_id.clone()),
        )
        .await;
        let mut harness = Self {
            app,
            native,
            messages,
        };
        harness.until(|app| app.feedback.ready).await;
        let target = harness.native.target.clone();
        harness.open(&target).await;
        harness
    }

    fn reduce(&mut self, message: Option<Msg>) {
        self.app.on_msg(message.expect("App message stream ended"));
        assert!(
            self.app.feedback.fatal.is_none(),
            "{:?}",
            self.app.feedback.fatal
        );
    }

    pub async fn until(&mut self, ready: impl Fn(&App) -> bool) {
        real_bounded(async {
            while !ready(&self.app) {
                let message = self.messages.recv().await;
                self.reduce(message);
            }
        })
        .await;
    }

    /// Answer follow-up model calls while reducing messages up to the caller's condition.
    pub async fn reply_until(&mut self, reply: &str, ready: impl Fn(&App) -> bool) {
        real_bounded(async {
            while !ready(&self.app) {
                tokio::select! {
                    message = self.messages.recv() => self.reduce(message),
                    Some(call) = self.native.calls.recv() => {
                        call.text(reply);
                        call.finish();
                    }
                }
            }
        })
        .await;
    }

    pub async fn submit_call(&mut self, prompt: &str) -> ModelCall {
        self.app.composer.set_text(prompt);
        self.app.on_action(Action::Submit { follow: false });
        self.next_call().await
    }

    pub async fn start_turn_in(&mut self, target: &SessionRef, prompt: &str) -> ModelCall {
        self.open(target).await;
        let call = self.submit_call(prompt).await;
        self.until(|app| {
            app.resident
                .find(target)
                .is_some_and(|s| s.state.data.active_turn_id.is_some())
        })
        .await;
        call
    }

    pub async fn next_call(&mut self) -> ModelCall {
        real_bounded(async {
            loop {
                tokio::select! {
                    call = self.native.calls.recv() => return call.expect("model fixture ended"),
                    message = self.messages.recv() => self.reduce(message),
                }
            }
        })
        .await
    }

    pub async fn another_session(&mut self) -> SessionRef {
        real_bounded(tasks::create_session(
            &self.native.client,
            self.native.target.agent_id.clone(),
            SessionOverrides::default(),
        ))
        .await
        .unwrap()
        .session
    }

    pub async fn open(&mut self, target: &SessionRef) {
        self.app.open_session(target.clone());
        self.until(|app| {
            !app.nav.loading_session
                && app
                    .resident
                    .current()
                    .is_some_and(|session| session.address() == *target)
        })
        .await;
    }

    pub fn key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        if let Some(action) = self.app.on_key(KeyEvent::new(code, modifiers)) {
            self.app.on_action(action);
        }
    }
    pub fn press(&mut self, code: KeyCode) {
        self.key(code, KeyModifiers::NONE);
    }
    pub fn ctrl(&mut self, code: KeyCode) {
        self.key(code, KeyModifiers::CONTROL);
    }
    pub fn type_text(&mut self, text: &str) {
        for character in text.chars() {
            self.press(KeyCode::Char(character));
        }
    }
    pub fn notices(&self) -> Vec<&str> {
        self.app
            .feedback
            .notices
            .iter()
            .map(|notice| notice.text.as_str())
            .collect()
    }
    pub fn screen(&mut self, width: u16, height: u16) {
        let _ = self.render_text(width, height);
    }
    pub fn render_text(&mut self, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| {
                crate::ui::draw(frame, &mut self.app);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        buf.content()
            .chunks(usize::from(width))
            .map(|row| {
                row.iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub async fn finish(mut self) {
        self.messages.close();
        self.app.host.local_files.finish().await;
        drop(self.app);
        self.native.finish().await;
    }
}
