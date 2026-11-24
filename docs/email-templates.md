# Porting React Email templates to the Rust server

The Next.js app kept its email templates as React Email components (`.tsx`). The Rust
server cannot render React, so templates must be recreated as server-side templates.
Both `tera` and `askama` are already dependencies in `Cargo.toml`.

## Choose one

| | Tera | Askama |
| --- | --- | --- |
| Rendering | runtime, from files | compile time, into the binary |
| Iteration | edit template, restart/reload | edit template, recompile |
| Type safety | context is `serde_json::Value` | struct fields are checked by rustc |
| Docker image | must copy `templates/` into final stage | single binary is enough |
| Best for | faithful port of markup-heavy React Email | small, stable templates |

**Recommendation:** use **Tera** while porting (HTML-first, easy to diff against the
TSX), then switch to Askama for the final templates if you want to keep the current
single-binary Dockerfile. If you use Tera, see the deployment note at the end.

## React Email → Tera mapping

React Email components compile down to tables and inline styles. Email clients do not
support external stylesheets, CSS grid, or most modern CSS, so keep the same structure.

| React Email | HTML / Tera |
| --- | --- |
| `<Html>` | `<!doctype html><html lang="en">…</html>` |
| `<Head>` | `<head><meta charset="utf-8"><meta name="viewport" …></head>` |
| `<Preview>text</Preview>` | hidden preview div (`display:none;max-height:0;overflow:hidden`) |
| `<Container>` | `<table role="presentation" width="100%" style="max-width:600px">` |
| `<Section>` / `<Row>` / `<Column>` | nested `<tr>` / `<td>` tables |
| `<Text>` | `<p style="...">{{ text }}</p>` |
| `<Heading as="h1">` | `<h1 style="...">…</h1>` |
| `<Button href={url}>` | `<a href="{{ url }}" style="display:inline-block;...">` (wrap in a table cell for Outlook) |
| `<Hr>` | `<hr style="border:0;border-top:1px solid #e5e7eb">` |
| `<Img src alt width>` | `<img src="{{ src }}" alt="{{ alt }}" width="{{ width }}">` |
| Tailwind `className` | inline `style="..."`; Tailwind classes are stripped by email clients |
| `{name}` interpolation | `{{ name }}` (Tera auto-escapes `.html.tera` output) |
| `{condition && <X/>}` | `{% if condition %}…{% endif %}` |
| `items.map(...)` | `{% for item in items %}…{% endfor %}` |

## Directory layout (Tera)

```text
templates/email/
├── layout.html.tera        # shared shell: doctype, preview, footer
├── verify_email.html.tera
├── verify_email.txt.tera   # plain-text twin
├── reset_password.html.tera
├── reset_password.txt.tera
├── invitation.html.tera
└── invitation.txt.tera
```

## Example: verification email

React Email source (what exists in the frontend repo):

```tsx
import { Body, Button, Container, Head, Heading, Html, Preview, Text } from "@react-email/components";

export default function VerifyEmail({ url, name }: { url: string; name: string }) {
  return (
    <Html>
      <Head />
      <Preview>Verify your Simplixin email</Preview>
      <Body style={{ background: "#f9fafb", fontFamily: "sans-serif" }}>
        <Container>
          <Heading>Welcome to Simplixin, {name}</Heading>
          <Text>Confirm your address to finish setting up your workspace.</Text>
          <Button href={url} style={{ background: "#4f46e5", color: "#fff", padding: "12px 20px" }}>
            Verify email
          </Button>
        </Container>
      </Body>
    </Html>
  );
}
```

Tera equivalent — `templates/email/layout.html.tera`:

```html
<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>{{ subject }}</title>
</head>
<body style="margin:0;background:#f9fafb;font-family:Arial,Helvetica,sans-serif;color:#111827">
  <div style="display:none;max-height:0;overflow:hidden;opacity:0">{{ preview }}</div>
  <table role="presentation" width="100%" cellpadding="0" cellspacing="0">
    <tr><td align="center" style="padding:32px 12px">
      <table role="presentation" width="100%" cellpadding="0" cellspacing="0"
             style="max-width:600px;background:#ffffff;border-radius:12px;padding:32px">
        <tr><td>{% block content %}{% endblock content %}</td></tr>
      </table>
    </td></tr>
  </table>
  <p style="max-width:600px;margin:16px auto;color:#6b7280;font-size:12px">
    Simplixin · sent to {{ to }}
  </p>
</body>
</html>
```

`templates/email/verify_email.html.tera`:

```html
{% extends "layout.html.tera" %}
{% block content %}
<h1 style="font-size:24px;margin:0 0 16px">Welcome to Simplixin, {{ name }}</h1>
<p style="font-size:16px;line-height:1.5;margin:0 0 24px">
  Confirm your address to finish setting up your workspace.
</p>
<table role="presentation" cellpadding="0" cellspacing="0">
  <tr><td style="border-radius:8px;background:#4f46e5">
    <a href="{{ url }}" style="display:inline-block;padding:12px 20px;color:#ffffff;
       text-decoration:none;font-weight:600">Verify email</a>
  </td></tr>
</table>
{% endblock content %}
```

`templates/email/verify_email.txt.tera`:

```text
Welcome to Simplixin, {{ name }}

Confirm your address to finish setting up your workspace:
{{ url }}

If you did not request this, you can ignore this email.
```

## Render and send (Tera)

This is implemented in `src/email/templates.rs` (with the `tera` `glob_fs` feature
enabled in `Cargo.toml`):

```rust
use crate::error::{ApiError, ApiResult};
use serde::Serialize;
use tera::{Context, Tera};

#[derive(Clone)]
pub struct EmailRenderer {
    tera: Tera,
}

impl EmailRenderer {
    pub fn new() -> ApiResult<Self> {
        let mut tera = Tera::new();                 // Tera 2.x: no glob argument
        tera.load_from_glob("templates/email/**/*")
            .map_err(|e| ApiError::internal(format!("email template load failed: {e}")))?;
        Ok(Self { tera })
    }

    pub fn render<T: Serialize>(
        &self,
        name: &str,
        ctx: &T,
    ) -> ApiResult<(String, String)> {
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
```

Use it from a handler instead of `format!("<p>…")`:

```rust
#[derive(serde::Serialize)]
struct VerifyContext<'a> {
    subject: &'a str,
    preview: &'a str,
    to: &'a str,
    name: &'a str,
    url: &'a str,
}

let (html, text) = state.email.renderer().render(
    "verify_email",
    &VerifyContext {
        subject: "Verify your Simplixin email",
        preview: "Verify your Simplixin email",
        to: &payload.email,
        name: &display_name,
        url: &verify_url,
    },
)?;

state.email.send(EmailMessage {
    to: vec![payload.email.clone()],
    subject: "Verify your Simplixin email".to_string(),
    html,
    text: Some(text),
    idempotency_key: Some(format!("verify-{user_id}")),
    ..Default::default()
}).await?;
```

Add `renderer: Arc<EmailRenderer>` to `EmailClient` (`EmailClient::new` loads it once at
startup so template errors surface immediately).

## Askama alternative (no runtime files)

```rust
use askama::Template;

#[derive(Template)]
#[template(path = "verify_email.html", escape = "html")]
struct VerifyEmail<'a> {
    name: &'a str,
    url: &'a str,
}

let html = VerifyEmail { name: &display_name, url: &verify_url }
    .render()
    .map_err(|e| ApiError::internal(e.to_string()))?;
```

Askama expects templates under `templates/` relative to the crate root, uses
`{{ name }}` with HTML escaping, and supports `{% if %}` / `{% for %}` like Tera. It
cannot be edited without recompiling, which is the trade for type safety and a
single-binary deploy.

## Rules when porting

- **Inline CSS only.** Lift Tailwind utility values into `style="…"`. Use tables for layout.
- **Keep a plain-text twin.** If no `.txt.tera` exists, `render()` should fail rather than send HTML-only mail.
- **Escape by default.** Tera escapes `.html.tera`; never use `| safe` on user-controlled values. Validate/allowlist any URL before putting it in `href`.
- **No secrets in templates** — no API keys, tokens beyond the single-purpose action token, or provider credentials.
- **Preview text** (`<div style="display:none…">`) is the email-client equivalent of the React `<Preview>`.
- **Idempotency**: Maileroo requires `reference_id` to be a 24-character hex string. `EmailClient` derives one from `EmailMessage::idempotency_key` (SHA-256 truncated), so arbitrary keys are safe.
- **Tests**: render each template in a unit test with sample data; assert the action URL appears, no `{{` remains, and the text twin is non-empty.

## Deployment note (Tera)

`Dockerfile` currently copies only `target/release/simplixin` into the final image. If
you use Tera, add:

```dockerfile
FROM debian:bookworm-slim
WORKDIR /app
COPY --from=builder /app/target/release/simplixin .
COPY --from=builder /app/templates ./templates
EXPOSE 8000
CMD ["./simplixin"]
```

and keep `load_from_glob("templates/email/**/*")` relative to `/app`. Both Dockerfiles
already copy `templates/`. With Askama no image change would be needed.

## Implemented templates

`templates/email/` currently contains `barebone.html.tera` (the React Email Barebone
equivalent: preview text, centered 600px container, greeting, heading, message, button,
divider, footer) plus `verify_email`, `reset_password`, and `invitation` HTML/plain-text
pairs. `EmailClient` holds an `Arc<EmailRenderer>`; register, resend, forgot-password,
and invitation handlers render through it. `cargo test` includes a render test that
asserts the action URL appears and no `{{` placeholders remain.
