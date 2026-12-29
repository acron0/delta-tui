use super::*;

#[test]
pub(crate) fn quit() {
    let app = snapshot!(setup_clone!(), "q");
    assert!(app.state.quit);
}

#[test]
pub(crate) fn quit_from_menu() {
    let app = snapshot!(setup_clone!(), "hq");
    assert!(!app.state.quit);
}

#[test]
pub(crate) fn confirm_quit_prompt() {
    let mut ctx = setup_clone!();
    ctx.config().general.confirm_quit.enabled = true;

    let app = snapshot!(ctx, "q");
    assert!(!app.state.quit);
}

/// Quitting has no default answer: enter leaves the question asked.
#[test]
pub(crate) fn enter_to_confirm_quit_does_nothing() {
    let mut ctx = setup_clone!();
    ctx.config().general.confirm_quit.enabled = true;
    let mut app = ctx.init_app();

    ctx.update(&mut app, keys("q<enter>"));

    assert!(!app.state.quit);
    assert_eq!(ctx.prompt_line(), "Really quit? [y/n] |");
}

#[test]
pub(crate) fn confirm_quit() {
    let mut ctx = setup_clone!();
    ctx.config().general.confirm_quit.enabled = true;

    let app = snapshot!(ctx, "qy");
    assert!(app.state.quit);
}
