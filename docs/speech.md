# Speech to text

Sup can write down what a voice message says, so an assistant that cannot hear can still read it. It is made for Arabic and English, and for the two mixed. The user downloads its model first. Everything runs on this PC.

## How it works

1. The user opens Settings → Assistants, Voice messages. The row names the size of the download.
2. Sup downloads the model from `huggingface.co` at a fixed revision and checks its SHA-256.
3. An assistant calls [`transcribe`](mcp.md#voice-messages) with a message.
4. Sup decodes the recording, cuts it into parts of up to 35 seconds at quiet places, and passes each one to the model.
5. The archive keeps the text with the message.

Sup never transcribes on its own. Nothing runs until an assistant asks.

| Part | Where |
| --- | --- |
| Model, download, splitting, the thread that runs it | [sup-speech](../crates/sup-speech/src/lib.rs) |
| Transcripts in the archive | [archive.rs](../crates/sup-store/src/archive.rs) |
| The `transcribe` tool | [hear.rs](../crates/sup-mcp/src/hear.rs) |
| Settings, and the sound of a file | [speech.rs](../crates/sup-ui/src/speech.rs), [look.rs](../crates/sup-ui/src/look.rs) |

`Engine` in sup-speech is the only thing the rest knows about a model.

## Model and runtime

Checked against the published files in December 2026.

| Choice | Pick | License | Why |
| --- | --- | --- | --- |
| Model | [Cohere Transcribe 2](https://huggingface.co/handy-computer/cohere-transcribe-2.0-gguf), Q4_K_M, at `c5ee570b152bafdede71a08da15a10526d889209` | Apache-2.0 | Fewest mistakes in Egyptian Arabic and in English on speech it was not trained on |
| Runtime | [transcribe.cpp](https://github.com/handy-computer/transcribe.cpp) 0.6 | MIT | Runs on the processor and on a Mac's GPU. Linked into Sup, so no DLL ships |

It knows 14 languages: Arabic, English, French, German, Italian, Spanish, Portuguese, Greek, Dutch, Polish, Chinese, Japanese, Korean and Vietnamese. It finds the language on its own.

On Windows it needs a processor with AVX2, from about 2013 on. Settings says so on an older one.

## Results

**Measured** on December 29, 2026 with 570 public clips, 74 minutes in all. Each cell is wrong words, then wrong letters. Lower is better. Egyptian Arabic has no fixed spelling, so a word spelled another way counts as wrong. The letters say more than the words.

| Speech | Clips | Cohere Transcribe 2 | Its small version | Cohere Arabic | Whisper large v3 turbo |
| --- | --- | --- | --- | --- | --- |
| Egyptian TV series, short lines ([Casablanca](https://huggingface.co/datasets/UBC-NLP/Casablanca)) | 120 | **40% / 17%** | 46% / 22% | 38% / 18% | 64% / 34% |
| Egyptian talk on YouTube ([MGB-3](https://huggingface.co/datasets/MightyStudent/Egyptian-ASR-MGB-3)) | 50 | **27% / 16%** | 28% / 17% | 29% / 18% | |
| Arabic radio and sermons ([Masri-Elders](https://huggingface.co/datasets/MohamedGomaa30/Masri-Elders)) | 50 | **28% / 23%** | 30% / 24% | 36% / 30% | |
| Egyptian mixed with English ([ArzEn](https://huggingface.co/datasets/marioraafat10/arzen-clean)) | 150 | **25% / 8%** | 32% / 15% | 6% / 3% * | 58% / 41% |
| The same, clips under 4 seconds | 50 | **29% / 15%** | 42% / 22% | 5% / 3% * | 65% / 50% |
| Egyptian mixed with English ([a second set](https://huggingface.co/datasets/MohamedRashad/arabic-english-code-switching)) | 50 | **26% / 13%** | 29% / 14% | 8% / 5% * | |
| English meetings ([AMI](https://huggingface.co/datasets/edinburghcstr/ami)) | 50 | **7% / 3%** | 10% / 6% | 10% / 6% | |
| English audiobooks (LibriSpeech) | 50 | **3% / 1%** | 3% / 2% | 1% / 1% * | 4% / 2% |

\* Cohere's Arabic model writes ArzEn's own notation, such as two dots for a pause, so it has most likely learned these sets. Its publisher does not say. On the sets without a star it is no better, and it cannot tell Arabic from English on its own.

An assistant can usually follow what was said. It cannot rely on every name or number.

**The language hint.** In a chat where at least a fifth of the recent messages are in Arabic, Sup tells the model to expect Arabic. A chat with few words follows the account's other recent chats. Without the hint the model wrote another language for 8 of the 50 short Egyptian clips, such as Japanese for a thank-you. With it, none. English meetings scored 7% either way.

**Speed and memory.** Measured on Windows with a Ryzen 7 3700X, on the processor only, through a release build of Sup and its MCP server. A 4-second voice note took 1.1 seconds, 13 seconds took 3.3 and 3 minutes took 35. That is about 5 times faster than real time. With other programs busy it fell to 2 to 4 times. The first recording takes about 7 seconds longer, while Sup checks and opens the model. Sup uses about 1.4 GB more memory while the model is open. The model leaves memory after 2 minutes without a recording.

## Safeguards

- **Loops.** A model can get stuck and write the same words until it runs out of room. This happened in 2 of the 570 clips. Sup cuts the repeats down and asks once more without a language hint.
- **Quiet parts** are skipped, because models invent words in silence.
- **A damaged model** is deleted and has to be downloaded again. Sup checks the whole file once per run, before its first use.

## Privacy

- Recordings and transcripts never leave the PC on their own. A transcript goes to an assistant that asks for the message, like any other text.
- The archive that holds the transcripts is encrypted.
- A transcript goes when its message is deleted, expires or is deleted for everyone. View-once messages get none.
- The download goes to `huggingface.co`, which sees the IP address. The request holds nothing about the user or the account.
- Erasing the account's data in Sup deletes the transcripts and the model.

## Not checked

- Real voice messages. Every score here is on public recordings.
- Phone calls recorded on speaker, loud streets and several people at once.
- Speed on a slow laptop.

## Run the checks

```powershell
cargo nextest run -p sup-speech -p sup-mcp
```

They use a made-up engine. For the real one, download the model in a mock Sup, send yourself a recording there and ask an assistant to transcribe it. The stages `speech-missing`, `speech-paused`, `speech-downloading`, `speech-ready` and `speech-failed` show each state in Settings.
