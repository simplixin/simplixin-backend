//! Server-side rendering of the React Email "Barebone" template family.
//! Templates live in `templates/email/` and are loaded once at startup.
use crate::error::{ApiError, ApiResult};
use serde::Serialize;
use tera::{Context, Tera};

#[derive(Clone)]
pub struct EmailRenderer {
    tera: Tera,
}

impl EmailRenderer {
    pub fn new() -> ApiResult<Self> {
        let mut tera = Tera::new();
        tera.load_from_glob(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../templates/email/**/*"
        ))
        .map_err(|e| ApiError::internal(format!("email template load failed: {e}")))?;
        Ok(Self { tera })
    }

    /// Render the HTML and plain-text twins for a template name.
    pub fn render<T: Serialize>(&self, name: &str, ctx: &T) -> ApiResult<(String, String)> {
        let context = Context::from_serialize(ctx)
            .map_err(|e| ApiError::internal(format!("email context error: {e}")))?;
        let html = self
            .tera
            .render(&format!("{name}.html.tera"), &context)
            .map_err(|e| ApiError::internal(format!("{name} html render failed: {e}")))?;
        let text = self
            .tera
            .render(&format!("{name}.txt.tera"), &context)
            .map_err(|e| ApiError::internal(format!("{name} text render failed: {e}")))?;
        Ok((html, text))
    }
}

#[derive(Debug, Serialize)]
pub struct BareboneContext<'a> {
    pub subject: &'a str,
    pub preview: &'a str,
    pub to: &'a str,
    pub greeting: &'a str,
    pub heading: &'a str,
    pub message: &'a str,
    pub action_url: &'a str,
    pub action_text: &'a str,
    pub footer: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_template_renders_without_leftovers() {
        let renderer = EmailRenderer::new().expect("templates must load from repo root");
        let ctx = BareboneContext {
            subject: "Verify your Simplixin email",
            preview: "Verify your Simplixin email",
            to: "someone@example.test",
            greeting: "Hi someone,",
            heading: "Verify your email",
            message: "Confirm your address to finish setting up your workspace.",
            action_url: "https://example.test/verify?token=abc",
            action_text: "Verify email",
            footer: "If you did not request this, you can ignore this email.",
        };
        let (html, text) = renderer.render("verify_email", &ctx).expect("render");
        assert!(html.contains("https://example.test/verify?token=abc"));
        assert!(text.contains("https://example.test/verify?token=abc"));
        assert!(!html.contains("{{"));
        assert!(!text.is_empty());
    }
}
