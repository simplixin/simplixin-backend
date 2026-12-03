# AI provider configuration

All AI features (PDF RAG, grounded answers, agent execution, AI MCP tools) use
OpenAI-compatible REST endpoints. The provider is configuration, not code.

## Environment

| Variable | Purpose | Default |
| --- | --- | --- |
| `EMBEDDING_PROVIDER` | `openai` or `google` | `openai` |
| `EMBEDDING_MODEL` | Embedding model | `text-embedding-3-small` / `gemini-embedding-001` |
| `EMBEDDING_DIMENSIONS` | Expected vector size | `1536` / `768` |
| `EMBEDDING_BASE_URL` | Embeddings endpoint base | provider default |
| `EMBEDDING_API_KEY` | Embedding key | falls back to `AI_API_KEY`, then provider key |
| `CHAT_PROVIDER` | `openai` or `google` | embedding provider |
| `CHAT_MODEL` | Chat model | `gpt-4o-mini` / `gemini-3.8-flash` |
| `CHAT_BASE_URL` | Chat endpoint base | provider default |
| `CHAT_API_KEY` | Chat key | `AI_API_KEY` → provider key → embedding key |
| `AI_API_KEY` | Shared key for both providers | unset |
| `GOOGLE_API_KEY` | Google AI Studio key | unset |
| `OPENAI_API_KEY` | OpenAI key | unset |

Google's OpenAI-compatible base URL is
`https://generativelanguage.googleapis.com/v1beta/openai`. The `dimensions`
request field is omitted for Google because its endpoint does not accept it.

## Vector storage

`public.embeddings.embedding` is dimension-agnostic (`extensions.vector`) so
switching from OpenAI (1536) to Google (768) needs no schema change. The HNSW
index uses cosine distance and is rebuilt by
`migrations/20261203000001_multi_provider_embeddings.sql`.

## Cost metering

Each chat completion returns a `usage` object. Agent executions record it in
`agent_messages.token_usage` and, when an active rate exists in `cost_rates`,
emit a `cost_events` row with `kind = chat` and `unit = 1k_tokens`. Embeddings
are metered by the RAG worker with `kind = embedding`. No price is guessed:
rates are inactive until an operator sets them.
