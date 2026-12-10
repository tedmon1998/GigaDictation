# Dictation completion and focus interruptions
Approved behavior: Enter stops capture, drains audio and awaits final recognition without submitting Enter. Temporary focus loss pauses insertion only; resume into the original field. Destroyed targets retain recovery.

1. Add controller Finish command and tests for recording, processing and idle; verify audio tail ordering.
2. Add Windows Enter hook active only during dictation, suppress key repeats through completion; clean up hook.
3. Wait on original field in runtime, keep transcript suffix until successful insertion; reset modifier deadline while unfocused.
4. Update usage, run Rust and Python tests, release build, inspect diff, push GitHub, replace installed EXE and restart.
