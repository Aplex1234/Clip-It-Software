# Light voice training scripts

These scripts trained `models/kws/clip-listener.onnx`, the model behind **Light voice mode**.

It is the keyword spotting encoder already bundled in `models/kws`, left unchanged, plus three tiny
networks (`r11.pt`, `r12.pt`, `r13.pt`) that listen for: clip that, clip it, save a clip,
screenshot this, screenshot that and cancel. The three vote, and the export joins everything into
one file.

They are the working scripts from the experiment, kept for reference. They expect an NVIDIA card
and run from one working folder. To rebuild the shipped file from the trained parts, only the last
step is needed.

| Step | Script | What it does |
| :--- | :--- | :--- |
| 1 | `g.py` | Makes spoken commands, near misses and small talk with free computer voices |
| 2 | `pack.py` | Packs voices, real speech and noise into shared files |
| 3 | `unpack.py`, `genneg.py` | Prepares hours of real talk with no commands in it (`dl.lst`, `dl3.lst`) |
| 4 | `genfeat.py`, `scene.py`, `build.py`, `gpu.py` | Simulates mic audio and runs it through the encoder |
| 5 | `mine.py` | Collects the real talk that comes closest to fooling a model |
| 6 | `strain.py`, `tr3.py`, `snet.py` | Trains the small networks |
| 7 | `rep.py`, `seval.py`, `feat.py` | Scores catches and false saves per hour |
| 8 | `export.py` | `python export.py r11.pt,r12.pt,r13.pt 0.5` writes `clip-listener.onnx` |

Step 1 uses the LibriTTS-R and VCTK Piper voices from the sherpa-onnx project (Kokoro voices are
used for scoring only). Real speech comes from AMI, LibriSpeech and The People's Speech, and noise
from DEMAND. No personal recordings were used for training, and none are included here.
Credits are in `licenses/THIRD-PARTY-NOTICES.txt`.
