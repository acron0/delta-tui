//! command-palette: the keys of the screen or finder it is opened over, with what each does.
//! Choosing one presses it there, so that it does exactly what it does from the keyboard.

use std::collections::BTreeMap;
use std::rc::Rc;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthStr;

use crate::{Res, app::App, menu::Menu, ops::Op, picker, term::Term};

/// Open the palette over the screen or finder in view.
pub(crate) fn open(app: &mut App, term: &mut Term) -> Res<()> {
    let keys = match app.state.screens.last().and_then(|s| s.finder.as_deref()) {
        Some(finder) => finder_keys(app, finder),
        None => screen_keys(app),
    };
    // What each key does starts in one column, two spaces after the longest key.
    let width = keys.iter().map(|(keys, _)| keys.width()).max().unwrap_or(0);
    let items = keys
        .into_iter()
        .map(|(keys, what)| {
            let pad = " ".repeat(width - keys.width() + 2);
            picker::PickerItem::new(format!("{keys}{pad}{what}"), picker::PickerData::Item(keys))
        })
        .collect();
    super::choose(
        app,
        term,
        picker::PickerState::new("Keys", items, false),
        Rc::new(press),
    )
}

/// Press `keys`, as config writes them, a space between the keys of a sequence.
fn press(app: &mut App, term: &mut Term, keys: String) -> Res<()> {
    for key in keys.split(' ') {
        let Ok(("", combos)) = crate::key_parser::parse_config_keys(key) else {
            continue;
        };
        for (modifiers, code) in combos {
            app.handle_event(term, Event::Key(KeyEvent::new(code, modifiers)))?;
        }
    }
    Ok(())
}

/// Every key on screens, a menu's after the key that opens it from the top level, and the keys
/// config gives features, commands, views, apps and agent prompts, with what each does.
fn screen_keys(app: &App) -> Vec<(String, String)> {
    let table = app.state.config.bindings.table();
    let opens: BTreeMap<Menu, &str> = table
        .iter()
        .filter(|listed| listed.menu == Menu::Root)
        .filter_map(|listed| match (&listed.op, listed.keys.first()) {
            (Op::OpenMenu(menu), Some(key)) => Some((*menu, key.as_str())),
            _ => None,
        })
        .collect();
    let general = &app.state.config.general;
    let feature_keys = general
        .diff_renderer
        .feature_keys
        .iter()
        .filter(|(_, key)| key.code != KeyCode::Null)
        .map(|(name, key)| {
            let what = if general.commands.contains_key(name) {
                format!("Run the command {name}")
            } else if general.views.contains_key(name) {
                format!("Open the view {name}")
            } else if general.apps.contains_key(name) {
                format!("Open the finder app {name}")
            } else if crate::ops::pr::is_agent_prompt(&app.state.config, name) {
                format!("Send the agent prompt {name}")
            } else {
                format!("Turn the feature {name} on or off")
            };
            (key_name(key.modifiers, key.code), what)
        });
    table
        .iter()
        .filter(|listed| listed.op != Op::CommandPalette)
        .filter_map(|listed| {
            let key = listed.keys.first()?;
            let keys = match listed.menu {
                Menu::Root => key.clone(),
                menu => format!("{} {key}", opens.get(&menu)?),
            };
            Some((keys, listed.op.description().into_owned()))
        })
        .chain(feature_keys)
        .collect()
}

/// The keys of `finder`: its app's, then those every finder has, with what each does.
fn finder_keys(app: &App, finder: &super::Finder) -> Vec<(String, String)> {
    let mut keys: Vec<(String, String)> = finder
        .app
        .keys
        .iter()
        .map(|(_, action)| {
            let what = match (&action.target, &action.argument) {
                (super::app::Target::Op, _) => "replace every match with what is typed".to_owned(),
                (target, super::app::Argument::Template(argument)) => {
                    format!("{} {argument}", target_name(*target))
                }
                (target, super::app::Argument::Command(command)) => {
                    format!("{} $({command})", target_name(*target))
                }
            };
            (action.key.clone(), what)
        })
        .collect();
    let bindings = &app.state.config.picker_bindings;
    for (combos, what) in [
        (&bindings.next, "move the cursor down"),
        (&bindings.previous, "move the cursor up"),
        (
            &bindings.switch_input,
            "switch between editing the command and the filter",
        ),
        (
            &bindings.switch_input_back,
            "switch between editing the command and the filter",
        ),
        (
            &bindings.toggle_list,
            "switch between the list and the tree",
        ),
        (&bindings.cancel, "close"),
    ] {
        if let Some(combo) = combos.first() {
            keys.push((
                combo.iter().map(|&(m, c)| key_name(m, c)).collect(),
                what.to_owned(),
            ));
        }
    }
    keys.push(("alt+up".to_owned(), "what was typed before".to_owned()));
    keys.push(("alt+down".to_owned(), "what was typed after".to_owned()));
    keys
}

fn target_name(target: super::app::Target) -> &'static str {
    use super::app::Target;
    match target {
        Target::Open => "open",
        Target::Edit => "edit",
        Target::AltEdit => "alt-edit",
        Target::Review => "review",
        Target::Run => "run",
        Target::Op => "op",
    }
}

/// A key as config writes it, such as `ctrl+s`.
fn key_name(modifiers: KeyModifiers, code: KeyCode) -> String {
    let mut name = String::new();
    for (modifier, word) in [
        (KeyModifiers::CONTROL, "ctrl+"),
        (KeyModifiers::ALT, "alt+"),
        (KeyModifiers::SHIFT, "shift+"),
    ] {
        if modifiers.contains(modifier) {
            name.push_str(word);
        }
    }
    match code {
        KeyCode::Char(' ') => name.push_str("space"),
        KeyCode::Char(c) => name.push(c),
        KeyCode::Enter => name.push_str("enter"),
        KeyCode::Esc => name.push_str("esc"),
        KeyCode::Tab => name.push_str("tab"),
        // As config writes it; the terminal sends it as backtab.
        KeyCode::BackTab => name.push_str("shift+tab"),
        KeyCode::Backspace => name.push_str("backspace"),
        KeyCode::Up => name.push_str("up"),
        KeyCode::Down => name.push_str("down"),
        KeyCode::Left => name.push_str("left"),
        KeyCode::Right => name.push_str("right"),
        other => name.push_str(&format!("{other:?}").to_lowercase()),
    }
    name
}
