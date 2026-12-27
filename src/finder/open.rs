//! Making finders: an app's, over what is given on the command line or piped in, and the
//! choosers menus open.

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use crate::{Res, app::App, screen::Screen, term::Term};

use super::command_row::QUERY;
use super::{Finder, Mode, Source, app, list};

/// What a finder opened to choose something does with what is chosen: the item's value, or
/// what is typed.
pub(crate) type Chosen = Rc<dyn Fn(&mut App, &mut Term, String) -> Res<()>>;

/// What a finder opened to choose something does once it is chosen.
pub(crate) struct Chooser {
    pub(super) chosen: Chosen,
    /// Whether what is typed may be chosen though it matches no item.
    pub(super) typed: bool,
}

/// Open the finder app `name` on top of the screen in view, its source run in the project's
/// root.
pub(crate) fn open_app(app: &mut App, term: &mut Term, name: &str) -> Res<()> {
    let size = term.size().map_err(crate::error::Error::Term)?;
    match finder_screen(app, size, name, None) {
        Ok(screen) => app.state.screens.push(screen),
        Err(error) => app.display_error(error),
    }
    Ok(())
}

/// What a finder lists in place of its app's source.
pub(crate) enum Given {
    /// A command, as typed on the command line, run in `dir`, a directory within the project's
    /// root ending in `/`, or empty for the root.
    Command { command: String, dir: String },
    /// Text piped to delta tui, its paths from `dir`.
    Rows { text: String, dir: String },
}

/// A screen of the finder app `name` in a terminal of `size`, its source run in the project's
/// root, or what is wrong. What is `given` is listed instead of the app's source, with the
/// finder starting in its filter.
pub(crate) fn finder_screen(
    app: &App,
    size: (u16, u16),
    name: &str,
    given: Option<Given>,
) -> Result<Screen, String> {
    let Some(parts) = app.state.config.general.apps.get(name) else {
        return Err(format!("There is no finder app called {name}"));
    };
    let mut definition = app::App::parse(name, parts)?;
    let root = app.state.workspace_root().map_err(|e| e.to_string())?;
    let reading = match definition.items {
        app::Items::Json => list::Reading::Json,
        app::Items::Rows => {
            let command = &app.state.config.general.diff_renderer.grep_command;
            let params = app.render_params((size.0, super::rows(size.1, 0).0));
            let Some(drawing) =
                crate::diff_renderer::renderer_command(command, &params, Some(&root))
            else {
                return Err(format!(
                    "{name} needs a delta that draws grep rows for delta tui: update delta"
                ));
            };
            list::Reading::Rows(list::Grep {
                command: shell_words::join(command),
                env: drawing
                    .get_envs()
                    .filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned())))
                    .collect(),
            })
        }
    };
    // What is given starts in the filter.
    if given.is_some() {
        definition.start = Mode::Filter;
        definition.query = String::new();
    }
    let (dir, source, rows) = match given {
        // A provider's list is made here, and has no command.
        None => match app::provider_of(&definition.source) {
            Some(provider) => (
                String::new(),
                Source::Provider,
                Some(provided(app, provider, &root)?),
            ),
            None => (String::new(), Source::Command, None),
        },
        Some(Given::Command { command, dir }) => {
            // A search's pattern is its query, as `{query}` is search's.
            match with_query(&command) {
                Some((source, query)) => {
                    definition.source = source;
                    definition.query = query;
                }
                None => definition.source = command,
            }
            (dir, Source::Command, None)
        }
        Some(Given::Rows { text, dir }) => (dir, Source::Stdin, Some(text)),
    };
    let runs = list::Runs { root, dir, reading };
    let finder = Finder::new(definition, runs, source, rows.as_deref());
    screen_of(app, size, finder).map_err(|e| e.to_string())
}

/// `command` with `{query}` in place of its search pattern, and the pattern, if delta tui
/// knows where its pattern is (see [`crate::commands`]).
fn with_query(command: &str) -> Option<(String, String)> {
    let argv = list::simple_argv(command)?;
    let model = crate::commands::model(&argv)?.ok()?;
    let at = model.pattern?;
    let pattern = argv[at].strip_prefix(&model.pattern_prefix)?.to_owned();
    let words: Vec<String> = argv
        .iter()
        .enumerate()
        .map(|(n, word)| match n == at {
            true if model.pattern_prefix.is_empty() => QUERY.to_owned(),
            true => format!("{}{QUERY}", shell_words::quote(&model.pattern_prefix)),
            false => shell_words::quote(word).into_owned(),
        })
        .collect();
    Some((words.join(" "), pattern))
}

/// A screen in a terminal of `size` that is `finder`, its selected row and its filter as the
/// config says.
fn screen_of(app: &App, size: (u16, u16), mut finder: Finder) -> Res<Screen> {
    finder.selected_background = selected_background(app);
    finder.list.exact = app.state.config.general.finder_exact;
    let mut screen = Screen::new(
        std::sync::Arc::clone(&app.state.config),
        app.render_params(size),
        Box::new(|_| Ok(vec![])),
    )?;
    screen.finder = Some(Box::new(finder));
    Ok(screen)
}

/// The JSON lines of the list `provider` gives, from delta tui itself, or what is wrong.
fn provided(app: &App, provider: &str, root: &Path) -> Result<String, String> {
    match provider {
        "config" => {
            let settings =
                crate::show_config::settings(&app.state.config, root).map_err(|e| e.to_string())?;
            Ok(settings
                .iter()
                .map(|setting| {
                    // What a setting does is said first, and shown and matched with its name:
                    // words further into its help match too much.
                    let summary = setting
                        .description
                        .split("\n\n")
                        .next()
                        .unwrap_or_default()
                        .replace('\n', " ");
                    let summary = summary
                        .split_inclusive(". ")
                        .next()
                        .unwrap_or_default()
                        .trim();
                    let list = |values: &[String]| match values {
                        [] => "nothing".to_owned(),
                        values => values.join(", "),
                    };
                    serde_json::json!({
                        "display": format!("{}  {summary}", setting.name),
                        "id": setting.name,
                        "name": setting.name,
                        "description": setting.description,
                        "default": list(&setting.default),
                        "value": if setting.set { list(&setting.values) } else { "the default".to_owned() },
                    })
                    .to_string()
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        other => Err(format!(
            "There is no provider called {other}: config is the one there is"
        )),
    }
}

/// The background of the line delta's `cat-command` highlights: `cat-highlight-line-style` as
/// the user sets it, else delta's default for its light or dark mode.
fn selected_background(app: &App) -> Option<crate::style::Color> {
    let renderer = &app.state.config.general.diff_renderer;
    let dir = app.state.config_dir();
    let set = renderer
        .options
        .get(&dir, None, &["cat-highlight-line-style"])
        .into_iter()
        .next()
        .flatten();
    let style = set.or_else(|| {
        Some(
            match renderer.color_mode? {
                crate::config::ColorMode::Light => "syntax #fff3cd",
                crate::config::ColorMode::Dark => "syntax #333333",
            }
            .to_owned(),
        )
    })?;
    // delta's words for colors gitu does not draw with mean no color here.
    let words: Vec<&str> = style
        .split_whitespace()
        .map(|word| match word {
            "syntax" | "auto" | "raw" | "omit" => "normal",
            word => word,
        })
        .collect();
    crate::config_git::parse_delta_style(&words.join(" "), false)
        .ok()?
        .style
        .bg
}

/// Open a finder over the screen in view, asking `prompt`, to choose one of `items`, or what is
/// typed if `typed`; it closes once one is chosen with enter and does `chosen` with it.
pub(crate) fn choose(
    app: &mut App,
    term: &mut Term,
    prompt: &str,
    items: Vec<crate::picker::PickerItem>,
    typed: bool,
    chosen: Chosen,
) -> Res<()> {
    let rows: Vec<String> = items
        .iter()
        .map(|item| {
            serde_json::json!({"display": item.display, "id": item.data.display()}).to_string()
        })
        .collect();
    let definition = app::App {
        name: prompt.to_owned(),
        source: String::new(),
        items: app::Items::Json,
        start: Mode::Filter,
        query: String::new(),
        debounce: Duration::ZERO,
        preview: None,
        keys: vec![],
    };
    let runs = list::Runs {
        root: app.state.workspace_root().unwrap_or_default(),
        dir: String::new(),
        reading: list::Reading::Json,
    };
    let size = term.size().map_err(crate::error::Error::Term)?;
    let source = Source::Chooser(Chooser { chosen, typed });
    let finder = Finder::new(definition, runs, source, Some(&rows.join("\n")));
    let screen = screen_of(app, size, finder)?;
    app.state.screens.push(screen);
    Ok(())
}
