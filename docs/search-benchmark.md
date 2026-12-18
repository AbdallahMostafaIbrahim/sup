# Search benchmark

Measured December 18, 2026 with archive version 13. Run it with:

```sh
cargo run --release -p sup-bench --example search_scale -- 1000000 100000
```

The first number is the archive size, the second the size of the archive the migration test builds at version 12. The example is not part of the test run. `SUP_BENCH_DIR=<folder>` keeps the archive there and reuses it on the next run.

## Setup

| Item | Value |
| --- | --- |
| Machine | AMD Ryzen 7 3700X, 8 cores, 32 GB RAM, Samsung SSD 970 EVO 1 TB, Windows 11 Pro |
| Build | Release, SQLCipher with FTS5 trigram index, two pooled readers |
| Dataset | 1,000,000 synthetic messages in 10,000 chats from 5,000 people; a fifth of chats are groups and a fifth of traffic goes to 100 busy chats |
| Text | 2 to 13 words each from about 70 English and 70 Arabic words, mixed in one message in six; diacritics, tatweel, alef forms, ta marbuta, alef maqsura and Arabic-Indic digits included; about 67 bytes of text per message |
| Extras | 3% documents with English or Arabic file names, 5% photos, 2% links, 1% rare codes such as `INV-123456`, 0.5% disappearing messages, 50 starred documents |
| People | Half in the address book, half known by push names |
| Queries | 40 results per page, as the search panel asks; seven runs each; the first run is cold after reopening the archive |

Everything is made up. No real account, contact or message is involved.

## Indexing and disk

Measured:

| Measure | Result |
| --- | --- |
| Insert 1,000,000 messages in batches of 10,000 | 215 s, about 4,600 messages per second |
| Disk growth, including the write-ahead log | 585 MB, about 613 bytes per message |
| Reopen with the key | 8 ms |
| Latest page of one busy chat | 1.2 ms |
| Migrate a version 12 archive of 100,000 messages | 2.7 s; 56 MB before, 59 MB after |
| Migrate a version 12 archive of 1,000,000 messages | 50 s; 558 MB before, 589 MB after |

Batches of 500 or more rows use a 64 MB page cache while they run, then shrink back to SQLite's 2 MB default. With the default cache the same run inserted about 1,800 messages per second; at 200,000 messages, 8 MB gave 3,500 and 32 MB gave 7,300 per second.

The migration adds the file and link fields and the sender index, refolds every row, then rebuilds the trigram index once in one transaction. It runs on the engine thread when the archive opens, so the window stays responsive but cached chats appear after it ends. The chat list shows its progress: "Updating the archive…" while a step without a measure runs, then "Updating search… 42%" while rows refold and fill the index in chunks by ID.

Measured December 18, 2026 on a busy machine, with the index filled in chunks: a version 12 archive of 300,000 messages took 22 to 26 s. Steps 13 and 14 ran 8 to 14 s before the search rebuild began, refolding took about 3 s and filling the index about 8 s. The single `rebuild` it replaced took 6 to 8 s on the same runs. Each whole percent is reported once, and the banner waits 400 ms so a quick upgrade shows nothing. `SUP_BENCH_APP_DIR=<folder>` writes the version 12 archive for `SUP_DATA_DIR=<folder> sup --mock`, to see the banner. The 1,000,000-message run was measured while other builds kept the processor busy; the rest ran on an idle machine.

## Queries

Measured on the idle machine:

| Query | Case | Hits | Median ms | Worst ms |
| --- | --- | --- | --- | --- |
| `meeting` | English, common | 40 | 0.9 | 6.0 |
| `coffee train` | English, two words | 40 | 1.5 | 6.5 |
| `hospital doctor exam` | English, three words | 40 | 10.6 | 11.7 |
| `INV-123456` | English, rare code | 0 | 0.4 | 2.5 |
| `zzzz` | No matches | 0 | 0.1 | 0.5 |
| `كتاب` | Arabic substring of `الكتاب` | 40 | 0.5 | 2.4 |
| `مدرسه` | Arabic, finds `المدرسة` | 40 | 0.6 | 2.7 |
| `مستشفي` | Arabic, finds `مستشفى` | 40 | 0.9 | 3.0 |
| `محمد` | Arabic, finds `مُحَمَّد` | 40 | 0.5 | 1.6 |
| `جميل` | Arabic, finds `جـــميل` | 40 | 0.5 | 1.6 |
| `في` | Short Arabic word | 40 | 0.3 | 1.4 |
| `ok` | Short English word | 40 | 0.3 | 1.0 |
| `5` | Finds `٥` | 40 | 0.4 | 0.6 |
| `في meeting` | Mixed short and long | 40 | 2.5 | 6.9 |
| `from:"Mona Hassan"` | Sender only | 40 | 2.5 | 5.4 |
| `from:"Mona كامل" budget` | Rare sender and a common word | 39 | 71.0 | 89.9 |
| `from:"Mona كامل"` | Rare sender only | 40 | 2.2 | 4.9 |
| `from:me report` | Own messages | 40 | 0.9 | 6.0 |
| `in:"group 15" plan` | Eleven chats and a common word | 40 | 101.2 | 106.1 |
| `has:document` | Documents | 40 | 0.4 | 1.0 |
| `has:image tomorrow` | Photos and a word | 40 | 13.8 | 14.4 |
| `has:link` | Links | 40 | 0.3 | 2.2 |
| `file:report` | File name | 40 | 0.8 | 4.4 |
| `file:عقد` | Arabic file name | 40 | 0.4 | 1.6 |
| `link:site42` | Link | 40 | 0.8 | 5.4 |
| `is:starred` | Starred | 40 | 0.1 | 0.4 |
| `after:2024-10-27 before:2024-11-26 budget` | A month mid-archive and a word | 40 | 69.9 | 71.6 |
| `after:2024-10-27 before:2024-11-26` | A month only | 40 | 0.1 | 0.3 |
| `meeting` in one busy chat | One chat, common word | 40 | 34.1 | 41.5 |
| `في` in one busy chat | One chat, short word | 40 | 15.5 | 17.8 |
| `zzzz` in one busy chat | One chat, no matches | 0 | 0.1 | 0.7 |
| `المستشفى` in one group | One group | 40 | 53.9 | 56.3 |
| `meeting`, page 2 | Next page | 40 | 0.9 | 4.8 |
| `في`, page 2 | Next page | 40 | 0.3 | 1.3 |
| `has:document`, page 2 | Next page | 40 | 0.4 | 1.8 |

Typical queries take under 3 ms. The slow cases combine a narrow filter with a word that is common across the archive but rare under the filter: one chat, a few chats, one sender or a month. They check windows of 2,000 word matches against the filter's index, then read the filter's rows. They stay under about 110 ms here.

## Edits, revokes and expiry

Measured on the same archive:

| Change | Time | Result |
| --- | --- | --- |
| Edit a message, then search its new English and Arabic words | 5.5 ms | Found |
| Revoke it, then search again | 1.6 ms | Gone |
| Expire 2,469 disappearing messages at once | 1,273 ms | Their words were found before and are gone after |

Store tests check the same at small scale for every field, including file names after an edit and links after a revoke.

## Limits

- The vocabulary is small, so most words match many rows. Real text has more rare words, which favors the index.
- A narrow filter with a word that is common in the archive and absent under the filter reads every row of the filter. Estimated from the per-row cost here, a chat of 50,000 messages would take several hundred milliseconds. The benchmark's busiest chat has about 2,000 messages.
- `has:` filters without words walk rows newest first. A kind that is rare in a large archive, such as voice notes in a text-only history, can scan far.
- A 1,000,000-message migration holds the cached inbox for about 50 s on this machine. A progress message is not built.
