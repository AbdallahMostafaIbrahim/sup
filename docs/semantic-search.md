# Search by meaning

Type "that restaurant she recommended" or "موعد الدكتور" and Sup also finds messages that share the idea but none of the words. It is off by default. Everything runs on this PC. See [interactions](interactions.md#search-and-media) for how results look.

## How it works

1. The user turns it on in Settings → Search and sees the download size first.
2. Sup downloads the model from `huggingface.co` at a fixed revision and checks each file's SHA-256.
3. One background thread turns each message into 256 numbers, newest messages first.
4. A query becomes 256 numbers too. The closest messages follow the word matches.

| Part | Where |
| --- | --- |
| Model, tokenizer, Arabizi, download | [sup-embed](../crates/sup-embed/src) |
| Encrypted index and ranking | [meaning.rs in sup-store](../crates/sup-store/src/meaning.rs) |
| Thread, scheduling, requests | [meaning.rs in sup-engine](../crates/sup-engine/src/meaning.rs) |
| Results and settings | [search.rs](../crates/sup-ui/src/search.rs), [meaning.slint](../crates/sup-ui/ui/meaning.slint) |

`Embedder` in sup-embed is the only thing the engine knows about a model. A local server or a hosted model could implement it later. Neither is built.

## Requests

Send `Request::SearchMeaning { filter, limit }`, or call `Engine::search_meaning`. Exactly one `Update::MeaningResults { filter, limit, hits, coverage }` comes back, whatever the state. The filter is the same `SearchFilter` word search takes, so the chat, sender and date limits apply. Each hit holds the stored message and a score up to 1. `coverage` says how far the answer can be trusted:

| Coverage | Meaning |
| --- | --- |
| `Full` | The index holds every message with words |
| `Partial { done, total }` | Indexing is not finished. Newest messages are in |
| `Unavailable` | The model is still downloading, or it failed |
| `Off` | The feature is off |

`file:`, `link:` and empty queries return no hits. `Request::Meaning(Ask)` turns the feature on or off, removes it, retries, or asks for its status.

## Model and runtime

Checked against the published files in December 2026.

| Choice | Pick | License | Why |
| --- | --- | --- | --- |
| Model | [bekko-embedding-v1-a25m](https://huggingface.co/hotchpotch/bekko-embedding-v1-a25m) at `44f0b8af0f487acd0ccf1a7cb7ae7a29a6dfc09c` | MIT | Best ranking of the models tried on the Arabic and English set, and small enough for a CPU |
| Runtime | rten 0.28 | MIT or Apache-2.0 | Pure Rust, so no DLL ships. Only the operators this model uses are linked |
| Tokenizer | Sup's own reader of the model's `tokenizer.json` | AGPL-3.0-or-later, as Sup | The Hugging Face `tokenizers` crate peaked at 396 MB while loading this file |

Mean reciprocal rank while choosing, on the same set as below. Higher is better:

| Model | Score |
| --- | --- |
| bekko a25m | 0.67 |
| Horizon small | 0.63 |
| bekko a8m | 0.59 |
| Multilingual MiniLM | 0.56 |
| Granite 97m | 0.53 |
| Arctic m v2 | 0.44 |
| Multilingual E5 small | 0.40 |

Cutting the 384 numbers to 256 did not change bekko's score (0.68 for both in that run). 192 gave 0.66 and 128 gave 0.64.

## Privacy

- Messages and queries never leave the PC.
- The download sends the user agent `Sup` and nothing about the user, the account or the version. The model server sees the PC's IP address and which model it asked for.
- Vectors reveal something about their messages, so they are encrypted. `meaning.db` is a SQLCipher file with its own key, protected by Windows like the other keys.
- A vector goes when its message is edited, deleted, revoked, cleared or expired. This happens within about two seconds while Sup runs, on battery too, and before any search answers. View-once messages are never indexed.
- Logging out deletes the index and turns the feature off. Erasing local data deletes the model too.

## Storage

The index is a separate file so it can be deleted whole and so the archive needs no migration. While the feature is on, triggers in the archive write the IDs of changed messages to a small queue. Turning it off drops the triggers, the queue, the file and its key.

Each message takes one byte per number for exact scores and one bit per number for a first pass. A search loads the one-bit codes into memory, picks the best 1,000 and scores those exactly from disk. A damaged index, a lost key or another model starts the index over.

## Work in the background

- While off, there is no thread, no model and no trigger.
- The model runs on two threads below normal priority, 16 messages at a time. After each batch it rests as long as the batch took.
- On battery and in battery saver, indexing waits. Searches still work.
- New messages wait up to five minutes, or until 64 are waiting, so one model load covers many. A search indexes up to 64 waiting messages before it answers.
- After two minutes without work, the model and the codes leave memory.
- Closing Sup stops the work at once. The next start continues.

## Weak matches

Sup hides a match that scores under 0.32, or more than 0.12 under the best match. Both numbers belong to this model. They were picked on the odd queries of the set and checked on the even ones:

| Queries | Right answer in the top 5 | Wrong results per query | Queries without an answer that still show something |
| --- | --- | --- | --- |
| Odd, used to pick | 0.66 | 1.7 | 1 of 6 |
| Even, held out | 0.73 | 1.6 | 2 of 6 |

So some shown results are wrong. That is why matches by meaning come after word matches, under their own heading.

## Results

Measured on December 24, 2026 on an AMD Ryzen 7 3700X with 32 GB of RAM and Windows 11 Pro, release build. Other programs were using the processor, so treat times as upper bounds.

### Finding messages

The set has 159 made-up messages and 128 queries that share no words with their answers, plus 12 queries without an answer. Word search finds none of the 128. R@1 is the share with a right answer first, R@5 in the first five, before weak matches are hidden. MRR is the mean reciprocal rank.

| Query to message | Queries | R@1 | R@5 | MRR |
| --- | --- | --- | --- | --- |
| English to English | 25 | 0.88 | 1.00 | 0.92 |
| English to Arabic | 20 | 0.80 | 0.85 | 0.82 |
| Arabic to English | 20 | 0.65 | 0.85 | 0.75 |
| Arabic to Arabic | 25 | 0.28 | 0.52 | 0.39 |
| Mixed | 8 | 0.88 | 1.00 | 0.94 |
| Arabizi to Arabizi | 8 | 0.62 | 0.88 | 0.77 |
| Arabizi to Arabic | 8 | 0.38 | 0.50 | 0.44 |
| Arabic to Arabizi | 8 | 0.38 | 0.88 | 0.51 |
| English to Arabizi | 6 | 0.33 | 0.50 | 0.39 |
| All | 128 | 0.61 | 0.79 | 0.69 |

Arabic to Arabic is the weakest large group. Most of those messages are Egyptian dialect.

For Arabizi, such as `ma3ad el doctor`, Sup also searches with the query rewritten in Arabic letters. The rewriting rules were written while looking at this set, so real Arabizi will do worse than the table.

### Speed and size

| Measure | Result |
| --- | --- |
| Download | 233,663,693 bytes in two files |
| Model load | 1.1 s, 223 MB of private memory |
| Memory left after unloading | 8 MB |
| Query to numbers | 16 ms median, 24 ms at 95% |
| Indexing | 92 short messages per second without rests |
| Executable without `live` | 87,337,472 bytes, 3,305,984 (3.9%) more than 0.1.3 |

While the feature is off, Sup costs the same as version 0.1.3. Two runs of each with `--mock`, idle for 30 seconds: 32.2 and 32.3 MB of private memory against 32.0, 15 threads in both, and 94 and 125 ms of processor time in both.

Searches at scale use made-up vectors: mixes of real ones plus noise. Times leave out turning the query into numbers. Recall is the share of the exact best 20 that the two-step search finds.

| Measure | 200,000 messages | 1,000,000 messages |
| --- | --- | --- |
| Index on disk | 68 MB | 342 MB |
| Codes in memory | 12 MB | 43 MB |
| First search, loading the codes | 181 ms | 795 ms |
| Search, median and 95% | 89 and 175 ms | 95 and 101 ms |
| Search in one chat, median | 7 ms | 56 ms |
| Search in the newest half, median and 95% | 99 and 189 ms | 310 and 706 ms |
| Recall of the exact best 20 | 0.966 | 0.910 |

Estimated, not measured: with rests, the first pass over 200,000 short messages takes about 70 minutes on this machine, and a million about six hours.

### Run it again

```sh
cargo run --release -p sup-bench --example meaning_eval -- <model folder>
cargo run --release -p sup-bench --example meaning_scale -- <model folder> 1000000
```

The model folder holds `model.onnx` and `tokenizer.json`. Neither example is part of the test run. The tests use a fake model and no network.

## Try it with mock data

```powershell
$env:SUP_DATA_DIR = "$env:TEMP\sup-meaning"
cargo run --release --locked -p sup -- --mock
```

Open Settings → Search and turn it on. When it says Ready, press Ctrl+Shift+F and type `cycling trip`.

## Limits

- The set is small and made up. A real archive has far more messages that come close, so expect more wrong results and lower recall than above.
- One vector covers one message. Sup does not join short messages into a conversation, so "yes, there" finds nothing.
- Only the first 1,024 characters, and at most 256 tokens, of a message count.
- Text in photos and voice notes is not read.
- Not tested: a real archive, a slow laptop, a processor without AVX2, and a proxy in front of the download.
