 sam-dev/lighthouse  [ 📓 About ]   Branches   Pull Requests   Actions                                                        ⚙️ Settings
────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────
 README.md
 ────────────────────────────────────────────────────────────────────────
 Lighthouse

 Keeps the light on for small harbors. One board drives the beam, the fog horn and the tide
 gauge, and keeps going when the network does not.

 Quick start

 ┃ cargo install lighthouse
 ┃ lighthouse run --harbor portland

 ┃ Tip
 ┃ Add --dry-run to see what the lamp would do without turning it.

 What it does

 • Turns the lamp once a minute, and says so when it is late
 • Sounds the horn every thirty seconds in fog
 • Reads tide tables from the harbor API and keeps a day of them on disk

 Pin │ Drives         │ Idle
 ────┼────────────────┼─────
 4   │ the lamp motor │ low
 7   │ the horn relay │ low












 j/k scroll · ctrl-d/u page · h back to the list · line 1 of 25 · / filter · > expand · - back · ctrl-c quit
