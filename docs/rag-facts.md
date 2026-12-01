# RAG memory (facts) optimization

Goal: find the needed facts at the first try without spending LLM calls on translating or "improving" text.

> The effect on quality has not been measured (no access to your data and model). After updating, calibrate with
> [cistern-search.md](cistern-search.md#calibration-in-five-minutes) and measure with `osy facts eval`.

## Status

| Item | Status |
|---|---|
| No query translation and no LLM "normalization" of a fact (diagnosis 1-3) | ✅ embedding of the original text |
| Deterministic `fact_query` without an LLM, skipping filler replies | ✅ |
| Auto-RAG does not search by the control prompt, one search per request (5) | ✅ |
| Lossless deduplication: exact duplicate, `replaces`, `keep_both` (4) | ✅ |
| Thresholds clamped in code, character budget of the facts block (7, partly) | ✅ |
| The prompt no longer demands "always call `search_fact`" (8) | ✅ |
| Search metric: explicit cosine instead of the default L2 (root of "searches badly") | ✅ `cistern`, see [cistern-search.md](cistern-search.md) |
| Hybrid search (vectors + words, RRF), relative window `fact_margin` (5, 6) | ✅ |
| Re-indexing old facts: `/facts reindex` | ✅ |
| `tags` in `remember_fact` (embedded together with the text) | ✅ |
| Short IDs (`#n`) in search results and similar-fact replies, `replaces = "#n"` | ✅ |
| Evaluation bench: `osy facts eval cases.jsonl` (recall, MRR, injected facts, noise), `--debug` raw scores | ✅ |
| Legacy `search_text` field removed from `UserFact` (no migration of old databases) | ✅ |
| `search_fact` with several `queries` in one call, LRU cache of query embeddings | ⏳ |
| Lexical channel over `tags` (tags currently influence the embedding only) | ⏳ |

## 1. Diagnosis (historical)

| # | What was in the code | Harm |
|---|---|---|
| 1 | **Query translation** (`whatlang` + LLM `translate_to_english`) | +1 LLM call and latency per non-English query; `whatlang` is unreliable on short strings |
| 2 | **Translation and expansion on write** (`normalize_fact_text`) | One more LLM call; the embedded text was a bloated English version far from a short query |
| 3 | The prompt asked for 3-7 keywords but the schema returned only `search_text` | Keywords generated and thrown away |
| 4 | Deduplication deleted **all** neighbours above 0.8 | A shared template tail inflated similarity: "User has a cat Tom" could erase "User has a dog Rex". Silent data loss |
| 5 | Auto-RAG searched by the **whole message** (and by the control prompt text on iterations > 0) | Blurred vector, garbage searched during recursion |
| 6 | Vector search only, although `search_fact` promised "semantic and keyword" | Names, versions, hardware models (`RTX 4070`) get smeared by embeddings |
| 7 | Absolute threshold `fact_similarity = 0.2` called `dist` in code, while the index used L2 | Unclear meaning; "searches badly" either way |
| 8 | The prompt said "Always call search_fact…" with auto-RAG on | An extra round: tool call → control iteration → another LLM call |
| 9 | No quality metrics | Thresholds tuned by eye |

## 2. Principle

No translation is needed: the embeddings model is multilingual, and cross-lingual matching is best served by **one space without intermediaries**.
The LLM that improves the query and the fact already exists: it is the orchestrator itself, which generates the tool call anyway.

## 3. Write: zero extra calls

```rust
pub struct RememberFact {
    /// Self-contained statement about the user, 3rd person, ≤200 chars, in the user's language.
    pub text: String,
    /// 2-5 short keywords (entities and topics) that make the fact easier to find.
    #[serde(default)] pub tags: Vec<String>,
    /// Short ID (like "#3") of an existing fact that this one updates or replaces.
    #[serde(default)] pub replaces: Option<String>,
    #[serde(default)] pub keep_both: bool,
}
```

- The embedding input is `text + "\n" + tags.join(", ")` (`Search::Document`), original language. `tags` are optional: plain `text` works.
- `UserFact { id, text, tags, created_at }`; `search_text` is gone. Old facts are re-embedded by `/facts reindex` (it embeds `text + tags`).
  Old on-disk records are **not** migrated.
- "Remember…" costs 1 LLM call (it used to cost 3).

## 4. Read: a deterministic query

Embedding of the query as is (`Search::Query`). Auto-RAG builds the query without an LLM (`fact_query`):

1. Only the latest user message; on iterations > 0 the facts of iteration 0 are reused.
2. `strip_markdown`, no code blocks, cut to ~300 characters.
3. Gate: skip filler replies ("ok", "yes", "thanks") and empty text.

Explicit `search_fact{query, limit}`: one query per call today; a `queries` list is still planned (⏳).

## 5. Hybrid search

Vector top-N plus exact word matches (names, versions, models) fused with RRF (`1/(60 + rank)`); implemented in `cistern`
([cistern-search.md](cistern-search.md)). The orchestrator prompt says: "Relevant facts are preloaded below. Call `search_fact` only if a specific detail is missing."

## 6. Result selection

- A **relative window** (`fact_margin`, default 0.12 below the best hit) plus a soft absolute minimum (`fact_similarity`, cosine).
- A limit by **character budget** (`facts_max_chars`, 800) and by count (`search_limit`).
- **Short IDs** (`#n`) in search results; the rules and facts blocks of the prompt carry no IDs at all.

## 7. Lossless deduplication

The kernel never deletes facts silently:

1. Exact text match (case and whitespace insensitive) → no-op.
2. Explicit `replaces` → delete exactly that fact, write the new one.
3. High similarity (≥ `dedup_similarity`, 0.92) and no `replaces` → **nothing is written**; the model gets the similar facts and decides:
   `replaces = "#n"` (update) or `keep_both = true`.

## 8. Evaluation bench

```bash
osy facts eval cases.jsonl           # production search with your thresholds
osy facts eval cases.jsonl --debug   # + raw scores (probe): where should fact_similarity be?
```

Each line: `{"query": "what is my video card", "expect": ["RTX 4070"]}`; an empty `expect` marks a "nothing relevant" query where any injected fact is noise.
30-50 pairs from real data (Russian, English, mixed, by names) are enough. Output per query: `ok`, `ok+noise`, `MISS` or `NOISE`; summary: recall, MRR,
average injected facts, share of noisy queries. Compare variants by changing `config.toml` between runs (`hybrid_search`, `fact_similarity`, `fact_margin`).

## 9. Extras (not done)

- LRU cache of query embeddings (256 entries): repeated queries in a session would be free.
- Batch embedding during `reindex`.
- A/B experiment (not default): a query template like `"User fact: {q}"`; helps some query/document models and hurts others.

## 10. Expected effect

Cost: reading a non-English query −1 LLM call, writing a fact −1 LLM call (−2 vs. the old three), fewer extra iterations because of `search_fact`.
The quality effect must be confirmed with the bench.
