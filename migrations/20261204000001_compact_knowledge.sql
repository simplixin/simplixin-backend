-- Store chunk text once (knowledge_chunks.content) and the original PDF in R2.
-- Full extracted text no longer needs a second copy in knowledge_documents.
alter table public.knowledge_documents drop column if exists content;

-- Derivable columns removed from embeddings: document_id (via chunk) and
-- dimensions (via the vector itself). workspace_id stays for RLS.
alter table public.embeddings drop column if exists document_id;
alter table public.embeddings drop column if exists dimensions;
