-- Google text-embedding-004 emits 768 dimensions. pgvector's HNSW index
-- requires a fixed-width vector column, so pin the column to 768 and rebuild
-- the index. Switching to a 1536-dim provider requires a companion migration.
drop index if exists public.embeddings_embedding_hnsw_idx;

alter table public.embeddings
  alter column embedding type extensions.vector(768)
  using embedding::extensions.vector;

create index if not exists embeddings_embedding_hnsw_idx
  on public.embeddings using hnsw (embedding extensions.vector_cosine_ops);
