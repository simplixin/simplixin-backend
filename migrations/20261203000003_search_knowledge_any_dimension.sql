-- pgvector HNSW columns no longer carry a fixed dimension, so the search RPC
-- must accept any vector dimension (Google 768 / OpenAI 1536).
drop function if exists public.search_knowledge(uuid, extensions.vector(1536), integer, text[]);

create or replace function public.search_knowledge(
  p_workspace uuid,
  p_query_embedding extensions.vector,
  p_match_count integer default 10,
  p_source_types text[] default null
)
returns table (
  chunk_id uuid,
  document_id uuid,
  source_id uuid,
  content text,
  similarity float,
  metadata jsonb
)
language sql
stable
security definer
set search_path = ''
as $$
  select q.chunk_id, q.document_id, q.source_id, q.content, q.similarity, q.metadata
  from (
    select distinct on (kc.id)
      kc.id as chunk_id,
      kc.document_id,
      kd.source_id,
      kc.content,
      (1 - extensions.cosine_distance(e.embedding, p_query_embedding))::double precision as similarity,
      kc.metadata
    from public.embeddings e
    join public.knowledge_chunks kc
      on kc.id = e.chunk_id
     and kc.workspace_id = p_workspace
    join public.knowledge_documents kd
      on kd.id = kc.document_id
     and kd.workspace_id = p_workspace
    join public.knowledge_sources ks
      on ks.id = kd.source_id
     and ks.workspace_id = p_workspace
    where e.workspace_id = p_workspace
      and kc.workspace_id = p_workspace
      and kd.workspace_id = p_workspace
      and ks.workspace_id = p_workspace
      and kd.status = 'indexed'
      and ks.status = 'active'
      and (p_source_types is null or ks.source_type = any(p_source_types))
      and public.is_workspace_member(p_workspace)
    order by kc.id, extensions.cosine_distance(e.embedding, p_query_embedding) asc
  ) q
  order by q.similarity desc
  limit least(greatest(coalesce(p_match_count, 10), 1), 100);
$$;
