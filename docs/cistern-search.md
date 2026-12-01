# Search and indexing in cistern

Description of `ContextTable` after the rework (`table.rs` + the new `lexical.rs`). `cistern` is an external crate: the code is not in this repository,
this document records the contract that Osy relies on.

## What was wrong

| Problem | Consequence |
|---|---|
| `nearest_to` without `distance_type`: LanceDB defaults to **L2**, while the threshold was `1 - coef`, as for cosine | The threshold depended on vector length. For normalized vectors `fact_similarity = 0.2` actually meant cosine ≥ 0.6 (too strict); for non-normalized vectors nothing passed. Deduplication at `0.8` actually removed facts with cosine ≈ 0.6 |
| The limit was applied before the filter and the result carried no score | The "tail" could not be cut and the threshold could not be calibrated |
| A single search path: vectors only | Names and versions (`RTX 4070`, `Neovim`) get smeared in the embedding |
| Reading both vectors and data | Extra traffic (especially in `read_all`) |
| Every `write` = a separate data file and version; no compaction | Reads slow down over time |
| `clear` kept the schema; switching the embeddings model (different dimension) broke writes | Manual re-creation only |
| `index(partitions, subvectors)` on any table, training errors swallowed, index metric L2 | PQ on a hundred vectors is pointless, `num_sub_vectors` might not divide the dimension |

## The `search` algorithm

```
query vector ──► [channel 1] cosine similarity (exact scan, or ANN when an index exists)
                    │  candidates: max(4·limit, 20), sim = 1 − distance
                    │  selection: sim ≥ min_similarity  AND  sim ≥ best − margin
query text ────► [channel 2] lexical word search (lexical.rs), only if text is given
                    │  hits are admitted independently of cosine
                    ▼
          rank fusion (RRF, k = 60) ─► top-limit ─► ScoredRecord{ score, similarity, lexical }
```

- **The metric is explicitly `Cosine`**, `similarity = 1 − _distance`. The threshold does not depend on vector length
  (regression test `similarity_is_cosine_and_scale_invariant`).
- **`margin`** cuts the tail: if the best hit is 0.82 and the rest are 0.55-0.60, that is noise even if the floor (`min_similarity`) is lower.
  Lexical hits are not cut by the margin.
- **RRF** is robust to the different scales of the channels; `score` is the fused rank normalized to 0..1 (1 = first in both channels).
- A failure of the lexical channel does not break the vector search.
- `read(vector, limit, coef)` is kept for compatibility: vector + threshold, no fusion.

## The lexical channel (`lexical.rs`)

Finds rare exact words without an index and without a stemmer:

1. Normalization: lower case, `ё → е`, words of letters and digits.
2. Word match: equal, or a common prefix of ≥ 3 characters and ≥ 60 % of the longer word (`кота ~ кот`, `использую ~ использует`;
   `пользователь ≁ пользуется`). Words with digits match exactly only.
3. Only **specific** query words: those found in at most 40 % of the documents (`пользователь`/"user" is in every fact and carries no signal);
   plus a short stop-word list (RU/EN); words of 1-2 letters are dropped.
4. Score: the idf-weighted share of matched specific words, in `(0, 1]`.

Checked on a prototype: "which video card RTX do I have" → only the RTX fact; "weather tomorrow" → nothing; "what is my cat called" → the cat fact.
The scan is stateless (no index to keep in sync), reads only the `id` and `data` columns, limit 20 000 rows (on bigger tables the channel is switched off).
Cross-lingual matches (`кофе` ~ `coffee`) are the job of the vector channel. The channel looks at the `text` field; `tags` of a fact influence the embedding only.

## Indexing and maintenance

| Mechanism | Behaviour |
|---|---|
| **No index below 4096 rows** | Exact scan: faster and more accurate than ANN; IVF-PQ cannot be trained on few vectors |
| `ensure_index()` | From 4096 rows builds IVF-PQ (cosine): `sqrt(rows)` partitions (2..1024), the number of sub-vectors is the largest divisor of the dimension that gives ≥ 8 dimensions per sub-vector. An existing index is left alone |
| Search with an index | `refine_factor = 5` recovers the accuracy lost by quantization |
| `optimize()` | Compacts small files, cleans old versions, indexes new rows |
| Auto-compaction | Stateless: once every 16 table versions and only on tables ≤ 200 000 rows (`write`, `write_batch`, `remove`) |
| `replace_all(items)` | Atomic replacement of the whole content (`Overwrite`): re-indexing after a model change, the dimension may change |
| Dimension check | Writing a vector of another dimension into a non-empty table is a clear error; into an empty one the table is re-created |

## Wiring

`mod lexical;` and `pub use table::{ContextTable, ScoredRecord, SearchOptions};` in `context/mod.rs`.

## In Osy

- `UserState::search_facts`: hybrid search, floor `fact_similarity` (now a real cosine, 0.3), `fact_margin` (0.12), `hybrid_search`.
- `UserState::probe_facts` and the chat command **`/facts probe <query>`**: top-10 without thresholds, with `sim` and `lex`. This is how the floor is calibrated for your embeddings model.
- `UserState::reindex_facts` and **`/facts reindex`**: recomputes the embeddings from the original text (+ tags). Nothing is written until all embeddings are ready; then an atomic replacement.
- **`osy facts eval cases.jsonl [--debug]`**: runs a file of cases through the real search and reports recall, MRR, injected facts and noise ([rag-facts.md](rag-facts.md#8-evaluation-bench)).

### Calibration in five minutes

1. `/facts reindex`.
2. `/facts probe` with 3-5 queries for which the fact certainly exists and 3-5 queries about nothing.
3. Put the floor `fact_similarity` between the `sim` of the best irrelevant hits and the `sim` of the relevant ones. Keep `fact_margin` at 0.1-0.15 if the relevant hits come in a tight group.
4. If the `sim` of relevant and junk hits is barely different, the embeddings model is a poor fit for short facts (the lexical channel helps then).
5. Put 30-50 real cases into `cases.jsonl` and compare settings with `osy facts eval`.
