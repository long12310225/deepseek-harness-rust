//! `dsh --setup`: the interactive model and credential wizard.
//!
//! The flow mirrors the reference `reasonix setup`: choose a model service,
//! choose a model, enter the API key (masked), confirm the endpoint, then write
//! the non-secret config and store the key in the Harness credential document.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Paragraph};

use super::config::{self, CliConfig, PROVIDERS, ProviderSpec, provider_spec};
use super::state::InputState;
use super::term;
use super::theme::Theme;

/// One parsed setup invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupInvocation {
    /// Write `./dsh-cli.json` instead of the home config.
    pub local: bool,
    /// Write this exact path.
    pub path: Option<PathBuf>,
}

/// The parse outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupParse {
    /// Run the wizard.
    Run(SetupInvocation),
    /// Help was printed.
    Exit {
        /// Process exit code.
        code: i32,
    },
}

/// Parse `dsh setup` arguments.
///
/// # Errors
///
/// Returns the usage message for an unknown option.
pub fn parse(args: &[String]) -> Result<SetupParse, String> {
    let mut local = false;
    let mut path = None;
    for argument in args {
        match argument.as_str() {
            "--local" | "-l" => local = true,
            "-h" | "--help" => {
                print!("{}", crate::help::SETUP_HELP);
                return Ok(SetupParse::Exit { code: 0 });
            }
            value if value.starts_with('-') && value != "-" => {
                return Err(format!("error: unknown option '{value}'"));
            }
            value => {
                if path.is_some() {
                    return Err("error: setup takes at most one path".to_owned());
                }
                path = Some(PathBuf::from(value));
            }
        }
    }
    Ok(SetupParse::Run(SetupInvocation { local, path }))
}

/// Run the setup wizard, returning the process exit code.
pub fn run(args: &[String]) -> i32 {
    let invocation = match parse(args) {
        Ok(SetupParse::Exit { code }) => return code,
        Ok(SetupParse::Run(invocation)) => invocation,
        Err(message) => {
            eprintln!("dsh: {message}");
            return 1;
        }
    };
    let path = invocation.path.unwrap_or_else(|| {
        if invocation.local {
            config::local_config_path()
        } else {
            config::home_config_path()
        }
    });
    let mut config = load_existing(&path);
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        config.normalize();
        return match config::save(&config, &path) {
            Ok(()) => {
                println!("已写入 {}（非交互模式，使用当前默认值）", path.display());
                println!("下一步：运行 `dsh` 进入交互式 CLI");
                0
            }
            Err(error) => {
                eprintln!("dsh: {error}");
                1
            }
        };
    }

    let mut terminal = match term::enter() {
        Ok(terminal) => terminal,
        Err(error) => {
            eprintln!("dsh: cannot start the setup wizard: {error}");
            return 1;
        }
    };
    let mut wizard = Wizard::new(config, path.clone());
    let result = wizard.run(&mut terminal);
    let _ = term::leave(&mut terminal);
    match result {
        Ok(Outcome::Saved) => {
            println!("已写入 {}", path.display());
            if wizard.key_stored {
                println!("API key 已保存到凭据文件");
            }
            println!(
                "模型: {} / {}",
                provider_spec(&wizard.config.provider).label,
                wizard.config.model
            );
            println!("下一步: dsh");
            0
        }
        Ok(Outcome::Cancelled) => {
            println!("已取消设置");
            0
        }
        Err(error) => {
            eprintln!("dsh: {error}");
            1
        }
    }
}

fn load_existing(path: &Path) -> CliConfig {
    let mut config = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<CliConfig>(&text).ok())
        .or_else(|| {
            let default_path = config::resolve_config_path();
            (default_path != path)
                .then(|| std::fs::read_to_string(&default_path).ok())
                .flatten()
                .and_then(|text| serde_json::from_str::<CliConfig>(&text).ok())
        })
        .unwrap_or_default();
    config.normalize();
    config
}

/// The wizard result.
enum Outcome {
    Saved,
    Cancelled,
}

/// One step of the wizard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Provider,
    Model,
    CustomModel,
    Key,
    BaseUrl,
    Confirm,
}

/// The wizard state.
struct Wizard {
    step: Step,
    provider: usize,
    model: usize,
    custom_model: Option<String>,
    key: InputState,
    base: InputState,
    existing_key: bool,
    key_stored: bool,
    config: CliConfig,
    path: PathBuf,
    error: Option<String>,
}

impl Wizard {
    fn new(config: CliConfig, path: PathBuf) -> Self {
        let provider = PROVIDERS
            .iter()
            .position(|spec| spec.id == config.provider)
            .unwrap_or(0);
        let spec = &PROVIDERS[provider];
        let (model, custom_model) =
            match spec.models.iter().position(|model| *model == config.model) {
                Some(index) => (index, None),
                None => (spec.models.len(), Some(config.model.clone())),
            };
        let existing_key = config::resolve_credential(spec.credential).is_some();
        let mut base = InputState::default();
        base.insert_str(&config.base_url);
        Self {
            step: Step::Provider,
            provider,
            model,
            custom_model,
            key: InputState::default(),
            base,
            existing_key,
            key_stored: false,
            config,
            path,
            error: None,
        }
    }

    fn spec(&self) -> &'static ProviderSpec {
        &PROVIDERS[self.provider]
    }

    fn models(&self) -> Vec<String> {
        let mut models = self
            .spec()
            .models
            .iter()
            .map(|model| (*model).to_owned())
            .collect::<Vec<_>>();
        models.push("自定义…".to_owned());
        models
    }

    fn is_custom(&self) -> bool {
        self.model >= self.spec().models.len()
    }

    fn chosen_model(&self) -> String {
        if self.is_custom() {
            self.custom_model.clone().unwrap_or_default()
        } else {
            self.spec().models[self.model].to_owned()
        }
    }

    fn run(&mut self, terminal: &mut term::Tui) -> Result<Outcome, String> {
        loop {
            terminal
                .draw(|frame| self.draw(frame))
                .map_err(|error| error.to_string())?;
            let event = event::read().map_err(|error| error.to_string())?;
            match event {
                Event::Key(key)
                    if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
                {
                    if let Some(outcome) = self.handle_key(key)? {
                        return Ok(outcome);
                    }
                }
                Event::Paste(text) => match self.step {
                    Step::Key => self.key.insert_str(&text),
                    Step::BaseUrl => self.base.insert_str(&text),
                    Step::CustomModel => {
                        let model = self.custom_model.get_or_insert_with(String::new);
                        model.push_str(&text);
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    fn handle_key(&mut self, key: KeyEvent) -> Result<Option<Outcome>, String> {
        self.error = None;
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Ok(Some(Outcome::Cancelled));
        }
        match key.code {
            KeyCode::Esc => {
                if self.step == Step::Provider {
                    return Ok(Some(Outcome::Cancelled));
                }
                self.back();
            }
            KeyCode::Up => self.up(),
            KeyCode::Down => self.down(),
            KeyCode::Enter | KeyCode::Tab => {
                if let Some(outcome) = self.advance()? {
                    return Ok(Some(outcome));
                }
            }
            KeyCode::Left => self.edit(|input| input.left()),
            KeyCode::Right => self.edit(|input| input.right()),
            KeyCode::Home => self.edit(|input| input.home()),
            KeyCode::End => self.edit(|input| input.end()),
            KeyCode::Backspace => self.edit(|input| input.backspace()),
            KeyCode::Delete => self.edit(|input| input.delete()),
            KeyCode::Char(character) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.edit(|input| input.insert(character));
            }
            _ => {}
        }
        Ok(None)
    }

    fn edit(&mut self, update: impl FnOnce(&mut InputState)) {
        match self.step {
            Step::Key => update(&mut self.key),
            Step::BaseUrl => update(&mut self.base),
            Step::CustomModel => {
                if let Some(model) = self.custom_model.as_mut() {
                    let mut input = InputState::default();
                    input.buffer = std::mem::take(model);
                    input.cursor = input.buffer.chars().count();
                    update(&mut input);
                    *model = input.buffer;
                }
            }
            _ => {}
        }
    }

    fn up(&mut self) {
        match self.step {
            Step::Provider => {
                self.provider = self.provider.saturating_sub(1);
                self.reset_for_provider();
            }
            Step::Model => self.model = self.model.saturating_sub(1),
            _ => {}
        }
    }

    fn down(&mut self) {
        match self.step {
            Step::Provider => {
                self.provider = (self.provider + 1).min(PROVIDERS.len() - 1);
                self.reset_for_provider();
            }
            Step::Model => self.model = (self.model + 1).min(self.models().len() - 1),
            _ => {}
        }
    }

    fn reset_for_provider(&mut self) {
        self.model = 0;
        self.custom_model = None;
        let spec = self.spec();
        self.existing_key = config::resolve_credential(spec.credential).is_some();
        self.base = InputState::default();
        self.base.insert_str(spec.base_url);
    }

    fn back(&mut self) {
        self.step = match self.step {
            Step::Provider => Step::Provider,
            Step::Model => Step::Provider,
            Step::CustomModel => Step::Model,
            Step::Key => {
                if self.is_custom() {
                    Step::CustomModel
                } else {
                    Step::Model
                }
            }
            Step::BaseUrl => Step::Key,
            Step::Confirm => Step::BaseUrl,
        };
    }

    fn advance(&mut self) -> Result<Option<Outcome>, String> {
        match self.step {
            Step::Provider => self.step = Step::Model,
            Step::Model => {
                if self.is_custom() {
                    if self.custom_model.is_none() {
                        self.custom_model = Some(String::new());
                    }
                    self.step = Step::CustomModel;
                } else {
                    self.step = Step::Key;
                }
            }
            Step::CustomModel => {
                if self.chosen_model().trim().is_empty() {
                    self.error = Some("模型 id 不能为空".to_owned());
                    return Ok(None);
                }
                self.step = Step::Key;
            }
            Step::Key => self.step = Step::BaseUrl,
            Step::BaseUrl => {
                if self.base.buffer.trim().is_empty() {
                    self.error = Some("接口地址不能为空".to_owned());
                    return Ok(None);
                }
                self.step = Step::Confirm;
            }
            Step::Confirm => {
                self.save()?;
                return Ok(Some(Outcome::Saved));
            }
        }
        Ok(None)
    }

    fn save(&mut self) -> Result<(), String> {
        let mut config = self.config.clone();
        config.provider = self.spec().id.to_owned();
        config.model = self.chosen_model();
        config.base_url = self.base.buffer.trim().to_owned();
        config.credential = self.spec().credential.to_owned();
        config.normalize();
        config::save(&config, &self.path)?;
        let key = self.key.buffer.trim();
        if !key.is_empty() {
            config::store_credential(&config.credential, key)?;
            self.key_stored = true;
        }
        self.config = config;
        Ok(())
    }

    fn draw(&self, frame: &mut Frame<'_>) {
        let theme = *Theme::at(0);
        let area = frame.area();
        frame.render_widget(Block::default().style(Style::default().bg(theme.bg)), area);

        let width = area.width.saturating_sub(4).min(66);
        let height = area.height.saturating_sub(2).min(17);
        let x = area.x + area.width.saturating_sub(width) / 2;
        let y = area.y + area.height.saturating_sub(height) / 2;
        let panel = Rect::new(x, y, width, height);

        let block = Block::bordered()
            .border_style(Style::default().fg(theme.primary))
            .title(Span::styled(
                " ⚡ DeepSeek Harness · 设置 ",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ))
            .style(Style::default().bg(theme.panel).fg(theme.fg));
        let inner = block.inner(panel);
        let mut lines: Vec<Line<'static>> = Vec::new();
        lines.push(Line::from(Span::styled(
            format!(" {}", self.title()),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(""));

        match self.step {
            Step::Provider => {
                for (index, spec) in PROVIDERS.iter().enumerate() {
                    lines.push(self.menu_line(&theme, index == self.provider, spec.label));
                }
            }
            Step::Model => {
                for (index, model) in self.models().iter().enumerate() {
                    lines.push(self.menu_line(&theme, index == self.model, model));
                }
            }
            Step::CustomModel => {
                lines.push(Line::from(Span::styled(
                    " 输入模型 id:",
                    Style::default().fg(theme.muted),
                )));
                lines.push(self.input_line(
                    &theme,
                    &self.custom_model.clone().unwrap_or_default(),
                    usize::MAX,
                ));
            }
            Step::Key => {
                let reference = self.spec().credential;
                lines.push(Line::from(Span::styled(
                    format!(" 凭据: {reference}"),
                    Style::default().fg(theme.muted),
                )));
                if self.existing_key {
                    lines.push(Line::from(Span::styled(
                        " 已保存过 key；留空回车则保留原值。",
                        Style::default().fg(theme.muted),
                    )));
                }
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    " 输入 API key（输入不回显）:",
                    Style::default().fg(theme.muted),
                )));
                let masked = "•".repeat(self.key.buffer.chars().count());
                lines.push(self.input_line(&theme, &masked, masked.chars().count()));
            }
            Step::BaseUrl => {
                lines.push(Line::from(Span::styled(
                    " 接口地址:",
                    Style::default().fg(theme.muted),
                )));
                lines.push(self.input_line_with_cursor(&theme, &self.base));
            }
            Step::Confirm => {
                lines.push(Line::from(Span::styled(
                    format!(" 服务: {}", self.spec().label),
                    Style::default().fg(theme.fg),
                )));
                lines.push(Line::from(Span::styled(
                    format!(" 模型: {}", self.chosen_model()),
                    Style::default().fg(theme.fg),
                )));
                lines.push(Line::from(Span::styled(
                    format!(" 地址: {}", self.base.buffer.trim()),
                    Style::default().fg(theme.muted),
                )));
                lines.push(Line::from(Span::styled(
                    format!(" 凭据: {}", self.spec().credential),
                    Style::default().fg(theme.muted),
                )));
                lines.push(Line::from(Span::styled(
                    format!(" 写入: {}", self.path.display()),
                    Style::default().fg(theme.muted),
                )));
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    " Enter 保存 · Esc 返回",
                    Style::default().fg(theme.primary),
                )));
            }
        }
        if let Some(error) = &self.error {
            lines.push(Line::from(Span::styled(
                format!(" ! {error}"),
                Style::default().fg(theme.warn),
            )));
        }
        let hint = match self.step {
            Step::Confirm => " Enter 保存 · Esc 返回 · Ctrl+C 取消",
            Step::Key | Step::BaseUrl | Step::CustomModel => {
                " Enter 下一步 · Esc 返回 · Ctrl+C 取消"
            }
            _ => " ↑/↓ 选择 · Enter 下一步 · Esc 返回",
        };
        while lines.len() + 2 < inner.height as usize {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(Span::styled(
            hint,
            Style::default().fg(theme.muted),
        )));
        frame.render_widget(Paragraph::new(Text::from(lines)).block(block), panel);
    }

    fn title(&self) -> String {
        let (current, total) = match self.step {
            Step::Provider => (1, 5),
            Step::Model | Step::CustomModel => (2, 5),
            Step::Key => (3, 5),
            Step::BaseUrl => (4, 5),
            Step::Confirm => (5, 5),
        };
        let name = match self.step {
            Step::Provider => "选择模型服务",
            Step::Model | Step::CustomModel => "选择模型",
            Step::Key => "填写 API key",
            Step::BaseUrl => "确认接口地址",
            Step::Confirm => "确认并保存",
        };
        format!("{current}/{total} {name}")
    }

    fn menu_line(&self, theme: &Theme, selected: bool, label: &str) -> Line<'static> {
        let (marker, style) = if selected {
            (
                " ❯ ",
                Style::default()
                    .fg(theme.primary)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            ("   ", Style::default().fg(theme.fg))
        };
        Line::from(vec![
            Span::styled(marker, Style::default().fg(theme.primary)),
            Span::styled(format!(" {label}"), style),
        ])
    }

    fn input_line(&self, theme: &Theme, text: &str, _cursor: usize) -> Line<'static> {
        Line::from(vec![
            Span::styled("  ", Style::default()),
            Span::styled(
                text.to_owned(),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled("▌", Style::default().fg(theme.primary)),
        ])
    }

    fn input_line_with_cursor(&self, theme: &Theme, input: &InputState) -> Line<'static> {
        let chars: Vec<char> = input.buffer.chars().collect();
        let cursor = input.cursor.min(chars.len());
        let before: String = chars[..cursor].iter().collect();
        let cursor_char = chars.get(cursor).copied();
        let after: String = chars.iter().skip(cursor.saturating_add(1)).collect();
        let mut spans = vec![
            Span::styled("  ", Style::default()),
            Span::styled(before, Style::default().fg(theme.fg)),
        ];
        spans.push(Span::styled(
            cursor_char.map_or_else(|| " ".to_owned(), |character| character.to_string()),
            Style::default().bg(theme.primary).fg(theme.badge_fg),
        ));
        if !after.is_empty() {
            spans.push(Span::styled(after, Style::default().fg(theme.fg)));
        }
        Line::from(spans)
    }
}

/// Center a rect in an area.
#[must_use]
pub fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_local_and_path_forms() {
        let parsed = parse(&["--local".to_owned()]).expect("parse");
        assert_eq!(
            parsed,
            SetupParse::Run(SetupInvocation {
                local: true,
                path: None
            })
        );
        let parsed = parse(&["out.json".to_owned()]).expect("parse");
        assert_eq!(
            parsed,
            SetupParse::Run(SetupInvocation {
                local: false,
                path: Some(PathBuf::from("out.json"))
            })
        );
        assert!(parse(&["--nope".to_owned()]).is_err());
    }

    #[test]
    fn custom_models_are_selected_from_the_tail() {
        let config = CliConfig {
            provider: "deepseek-official".to_owned(),
            model: "my-model".to_owned(),
            ..CliConfig::default()
        };
        let wizard = Wizard::new(config, PathBuf::from("x.json"));
        assert!(wizard.is_custom());
        assert_eq!(wizard.chosen_model(), "my-model");
        assert_eq!(wizard.models().last().map(String::as_str), Some("自定义…"));
    }

    #[test]
    fn centers_a_panel() {
        let rect = centered(Rect::new(0, 0, 100, 40), 60, 16);
        assert_eq!(rect.x, 20);
        assert_eq!(rect.y, 12);
    }
}
