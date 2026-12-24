//! The current time. Tests can set another one.

use gpui_kit::{App, Global};
use jiff::Timestamp;

/// The time tests pretend it is.
pub struct TestClock(pub Timestamp);

impl Global for TestClock {}

pub fn now(cx: &App) -> Timestamp {
    cx.try_global::<TestClock>().map_or_else(Timestamp::now, |clock| clock.0)
}
