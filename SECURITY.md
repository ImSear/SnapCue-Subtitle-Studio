# Security policy

## Reporting a vulnerability

Please **do not open a public issue** for a security problem. Use GitHub's private vulnerability reporting
(**Security → Report a vulnerability** on the repository page) and include:

- what is affected (version, component) and what an attacker can do;
- steps or a sample file that reproduce it.

You will get an answer as soon as the maintainer can read it. Please allow time for a fix before disclosing the
details.

## Scope

SnapCue: Subtitle Studio is a desktop application that opens subtitle, video and audio files from the user's own
computer, runs optional local OCR and speech models, can run Lua scripts (Automation 4) the user chooses, and can call
cloud services (Gemini, DeepL, Google Lens) only with the user's own keys. Reports about malformed media or subtitle
files, script sandbox escapes, and the handling of stored credentials (Windows credential store) are in scope.

## Supported versions

Only the latest release is supported.
