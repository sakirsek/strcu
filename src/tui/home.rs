//! Marking the network this computer is on as home, asked about when the home network is let in. Linux only: Windows asks
//! about each new network by itself.

use super::frame::{Frame, Tone};
use super::{Io, Notice, Step, bullet, choose, footer, header, hint_back, option, prompt};
use crate::i18n::{self, Lang, Msg};
use crate::sys::networks;

pub fn view(t: &Lang, network: &str, typed: &str, notice: Option<&Notice>) -> Frame {
    let mut f = Frame::default();
    header(&mut f, &t.t("set.lan"), Vec::new());
    f.text(Tone::Strong, t.render(&Msg::new("home.ask").with("name", network)));
    f.blank();
    bullet(&mut f, &t.t("home.note1"));
    bullet(&mut f, &t.t("home.note2"));
    f.blank();
    option(&mut f, 1, &t.t("home.yes"), None);
    option(&mut f, 2, &t.t("home.no"), None);
    f.blank();
    prompt(&mut f, t, Some(1), typed);
    super::notice(&mut f, t, notice);
    footer(&mut f, &[hint_back(t)]);
    f
}

/// Asks about the network, unless it is marked already, and marks it. Done with something to say when it did.
pub async fn ask(io: &mut impl Io) -> Step<Option<Notice>> {
    let Some(network) = networks::unmarked() else { return Step::Done(None) };
    let t = i18n::term();
    let mut failed: Option<Notice> = None;
    loop {
        match choose(io, 2, Some(1), |typed| view(t, &network.name, typed, failed.as_ref())).await {
            Step::Done(1) => {}
            Step::Done(_) | Step::Back => return Step::Done(None),
            Step::Quit => return Step::Quit,
        }
        let mut f = Frame::default();
        header(&mut f, &t.t("set.lan"), Vec::new());
        f.text(Tone::Dim, t.t("home.marking"));
        io.draw(&f);
        match network.mark() {
            Ok(()) => return Step::Done(Some(Notice::Ok(Msg::new("home.marked").with("name", network.name)))),
            Err(e) => failed = Some(Notice::Err(Msg::new("home.failed").with("why", i18n::from_error(&e)))),
        }
    }
}
