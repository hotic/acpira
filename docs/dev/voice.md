# Voice input

Speech to text for the prompt fields: TinyASR on this machine (`rust/crates/acpira-voice`), or on macOS desktop and iOS the system's recognizer. Audio never leaves the machine with the offline model.

## Shape

- The shell listens, never the engine: macOS grants the microphone to the app the user talks into (the responsible process), and the machine engine belongs to none. Each shell starts `acpira voice` as its own child on a page's first `voice` message and relays both ways without reading: `acpira-desktop/src/voice.rs`, `engine-client/voice.ts`, IntelliJ's `VoiceWorker.kt` are one design in three languages. The wire is at the top of `worker.rs`.
- The page asks nothing until the first press or the voice settings, so a window nobody dictates in runs no process. An idle one ends after 3 minutes (the model holds ~80 MB).
- `window.__acpira.voice` is the shell saying it can listen; `system: true` adds the system's recognizer (`apps/desktop/src/mac/speech.rs`, in the app itself). Both answer `info`: the worker with packs and microphones, the system recognizer with its languages.
- No button where the shell runs away from the microphone: VS Code in a remote or browser window (the extension runs on that host), IntelliJ in split mode (the backend does). Audio would have to be recorded in the page, and VS Code's webviews are refused the microphone.
- The recognizer goes back on its words, so `text` always carries the whole dictation and the page replaces only the tail that changed (`voiceText.ts`), typed through `execCommand` to keep undo. The field is read-only meanwhile, which is what keeps the tail where it was.

## Microphones

- Under the hardened runtime the binary that records needs `com.apple.security.device.audio-input` itself, besides the app: the engine is signed with `apps/desktop/Entitlements.plist` in every package (`sign-mac.mjs`). VS Code and IntelliJ IDEA carry the entitlement and a usage string of their own.
- cpal names a macOS device `coreaudio:<UID>`; the setting keeps that, and `speech.rs` strips it. An `AVAudioEngine` takes a device only through its input node's `AUAudioUnit` and only before the node's format is read. All five inputs tried ran at 48 kHz: a device whose rate differs from the system default's is untried.
- A chosen microphone that is unplugged falls back to the default.
- Linux records through `parec`, `pw-record` or `arecord`: the engine is a static binary and cannot load ALSA. Only `pactl` names microphones, so without it the choice is the default alone.

## Packs

- A pack fits only the recognizer it was built with, so its digest is compiled in (`packs.rs`) and the build's signature covers it; no manifest is fetched. Sources in order: `dl.acpira.com`, the project's `voice-models-<n>` Release, the author's repository at a pinned commit (`docs/releasing.md`).
- One copy per machine in `<ACPIRA_HOME>/models/asr/`, shared by every shell. A download resumes from its partial file.
- The user picks a pack, one at a time; `voiceLanguage` keeps the language that means. A pack of several (`en-ru-uk`, `fr-de`, `en-es-it-pt`) has to be told which is spoken: under another's name it writes nonsense or nothing. `zh`, `ja` and `ko` also hear English, whole sentences included (`also` in `packs.rs`); the others hear nothing outside their own.
- `zh` writes Simplified in one take and Traditional in the next. `script: 'hans'` on `start` turns it all into Simplified (`script.rs`); a Traditional interface gets what the model wrote, since the way back is ambiguous.
- `rust/patches/tinyasr` is the author's crate at the pinned commit, changed in `context.rs` only (its `Cargo.toml` says how): the published 0.1.0 has no context words. It is optimized in dev builds too, being unusable otherwise.
- Context words raise a term's odds only: a long list costs time on every partial result and starts to put words where none were said, hence the caps (100 of the user's own, the rest from the workspace and agent names).
- The `zh` model writes the word mark `▁` at the start of a sentence and where Chinese meets Latin text, nowhere else: a Chinese context word encoded with it alone never matches inside a sentence.
- Context words are weighed per piece (`WORDS_SCORE`), a Latin name having up to one per letter, so it is the long names that turn up unsaid when the weight rises. Judge a change on sentences that hold a word sounding like a dictionary word (绘画 / 会话) too: swapping same-sounding words after recognition fixed more terms, and turned 搞不定 into 搞补丁.

## System recognizer

- On this Mac where the language has a model here, else Apple's servers, one minute at most.
- `SFSpeechRecognizer` restarts its transcription after a pause: `acpira_desktop::speech::Transcript` keeps the sentences before it.
- Errors 1110 (nothing heard), 216 and 301 (stopped) are ends, not failures; `kLSRErrorDomain` 201 is Dictation switched off in System Settings.

## iOS

- The system recognizer only (`AcpiraUI/Chat/Dictation.swift`); `VoiceDraft.swift` is the take, `VoiceBar.swift` the recorder and its bubble. The phone listens itself and sends text, so the paired computer needs no microphone, and of the voice settings only `voiceWords` reaches it: its on/off switch is its own (`Prefs.voiceInput`), the computer's being about that computer's microphone.
- A take that ends unasked (a call, the background, the recognizer's minute) goes to the field, never out as a message.
- `-popup voice`, `voice.edit` and `voice.hold` play a scripted take in the simulator.
- Open: the offline model on phones needs a binding in `acpira-mobile`. Android and HarmonyOS have no voice input yet.

## Trying it

- `acpira voice --wav FILE` hears a 16-bit WAV file in the microphone's place, everything after it being the real path.
- LAB: `lab/voice-input.preview.html` (a scripted shell) shows the composer and the settings page.
