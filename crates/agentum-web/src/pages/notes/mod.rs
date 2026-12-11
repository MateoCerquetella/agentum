//! Notes: the Notes app over your notes files ([`files`], laid out like Apple Notes).
//! `?note=<id>` opens a note; `?quick=1` opens the quick panel (the floating note).
mod assist;
mod files;

use super::Pane;
use agentum_ui::prelude::*;

pub fn page(_pane: Pane) -> AnyView {
    let quick = use_param("quick");
    (move || {
        if quick.get().as_deref() == Some("1") && crate::plugins::is_on("floatnote") {
            agentum_plugin_floatnote::web::panel()
        } else {
            view! { <div class="notes"><files::Files/></div> }.into_any()
        }
    }).into_any()
}
