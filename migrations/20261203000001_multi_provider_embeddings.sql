-- Google's text-embedding-004 emits 768 dimensions, OpenAI emits 1536.
-- Keep the vector column dimension-agnostic so either provider can be selected
-- with configuration alone. The HNSW index is rebuilt without a typmod.
drop index if exists public.embeddings_embedding_hnsw_idx;

alter table public.embeddings
  alter column embedding type extensions.vector
  using embedding::extensions.vector;

create index if not exists embeddings_embedding_hnsw_idx
  on public.embeddings using hnsw (embedding extensions.vector_cosine_ops);
