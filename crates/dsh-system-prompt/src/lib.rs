//! Composable system-prompt sections.

#![forbid(unsafe_code)]

/// Named placement for one section.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SectionOrder {
    /// Agent identity and model.
    Persona,
    /// Environment and working directory.
    Environment,
    /// Tool guidance.
    Tools,
    /// Plugin-provided context.
    Context,
}

/// One rendered section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// Stable section name.
    pub name: String,
    /// Placement.
    pub order: SectionOrder,
    /// Text.
    pub text: String,
}

/// Builds an ordered system prompt.
#[derive(Clone, Debug, Default)]
pub struct SystemPromptBuilder {
    sections: Vec<Section>,
}

impl SystemPromptBuilder {
    /// Start a builder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add the headless persona.
    #[must_use]
    pub fn persona(mut self, model: &str) -> Self {
        self.push(
            "persona",
            SectionOrder::Persona,
            format!("You are a coding agent powered by the {model} model."),
        );
        self
    }

    /// Add an environment section.
    #[must_use]
    pub fn environment(mut self, cwd: &str) -> Self {
        self.push(
            "environment",
            SectionOrder::Environment,
            format!(
                "Working directory: {cwd}\nPlatform: {}\nDate: {}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        );
        self
    }

    /// Add arbitrary text.
    pub fn push(&mut self, name: impl Into<String>, order: SectionOrder, text: impl Into<String>) {
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        self.sections.push(Section {
            name: name.into(),
            order,
            text,
        });
    }

    /// Sections in stable order.
    #[must_use]
    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    /// Render with blank lines between sections.
    #[must_use]
    pub fn render(&self) -> String {
        let mut sections = self.sections.clone();
        sections.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.name.cmp(&right.name))
        });
        sections
            .into_iter()
            .map(|section| section.text)
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_persona_and_environment_in_order() {
        let prompt = SystemPromptBuilder::new()
            .persona("deepseek-v4-flash")
            .environment("/tmp/project")
            .render();
        assert!(
            prompt.starts_with("You are a coding agent powered by the deepseek-v4-flash model.")
        );
        assert!(prompt.contains("Working directory: /tmp/project"));
    }

    #[test]
    fn skips_empty_sections() {
        let mut builder = SystemPromptBuilder::new();
        builder.push("empty", SectionOrder::Context, "   ");
        assert!(builder.render().is_empty());
    }
}
