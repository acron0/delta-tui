use std::ffi::OsString;
use std::{process::Command, rc::Rc};

use crate::{
    Res,
    app::{App, State},
    git,
    item_data::ItemData,
    menu::arg::Arg,
    picker::{PickerParams, PickerState},
    term::Term,
};

use super::{Action, OpTrait, selected_rev};

pub(crate) fn init_args() -> Vec<Arg> {
    vec![
        Arg::new_flag("--no-commit", "Don't commit", false),
        Arg::new_flag("--signoff", "Add Signed-off-by lines", false),
        Arg::new_flag("--edit", "Edit commit message", false),
    ]
}

pub(crate) struct CherryPickAbort;
impl OpTrait for CherryPickAbort {
    fn get_action(&self, _target: &ItemData, _screen: &crate::screen::Screen) -> Option<Action> {
        Some(Rc::new(|app: &mut App, term: &mut Term| {
            let mut cmd = Command::new("git");
            cmd.args(["cherry-pick", "--abort"]);
            app.run_cmd_interactive(term, cmd)?;
            Ok(())
        }))
    }

    fn display(&self, _state: &State) -> String {
        "Abort".into()
    }
}

pub(crate) struct CherryPickContinue;
impl OpTrait for CherryPickContinue {
    fn get_action(&self, _target: &ItemData, _screen: &crate::screen::Screen) -> Option<Action> {
        Some(Rc::new(|app: &mut App, term: &mut Term| {
            let mut cmd = Command::new("git");
            cmd.args(["cherry-pick", "--continue"]);
            app.run_cmd_interactive(term, cmd)?;
            Ok(())
        }))
    }

    fn display(&self, _state: &State) -> String {
        "Continue".into()
    }
}

pub(crate) struct CherryPick;
impl OpTrait for CherryPick {
    fn get_action(&self, target: &ItemData, _screen: &crate::screen::Screen) -> Option<Action> {
        let rev = target.rev();
        Some(Rc::new(move |app: &mut App, term: &mut Term| {
            // The menu has closed by the time one is chosen.
            let args = app.state.pending_menu.as_ref().unwrap().args();
            let picker = PickerState::with_refs(PickerParams {
                prompt: "Cherry-pick".into(),
                refs: &git::branches_tags(&*app.state.repo()?)?,
                exclude_ref: git::head_ref(&*app.state.repo()?)?,
                default: rev.clone().or_else(|| selected_rev(app)),
                allow_custom_input: true,
            });
            crate::finder::choose(
                app,
                term,
                picker,
                Rc::new(move |app, term, rev| cherry_pick(app, term, &rev, &args)),
            )
        }))
    }

    fn display(&self, _state: &State) -> String {
        "Cherry-pick commit(s)".into()
    }
}

fn cherry_pick(app: &mut App, term: &mut Term, input: &str, args: &[OsString]) -> Res<()> {
    let mut cmd = Command::new("git");
    cmd.arg("cherry-pick");
    cmd.args(args);
    cmd.arg(input);
    app.run_cmd_interactive(term, cmd)
}
