//! Today against made-up mail, events, notes and a fake model, with the clock fixed
//! (AGENTUM_TEST_NOW). Tests that touch Today's process-wide state take `kit::TODAY`.
use crate::tests::kit::*;
use serde_json::{json, Value};

mod day;
mod workspace;
