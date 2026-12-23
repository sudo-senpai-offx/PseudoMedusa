# Android Share Sheet → Termux integration (SDM439)

PseudoMedusa's native scripts live in `scripts/`. On your phone:

1. Install **Termux from F-Droid** (not Play Store).
2. `pkg install ffmpeg imagemagick libvips qpdf poppler pandoc termux-tools`
3. Copy `scripts/*.sh` into `~/.shortcuts/` inside Termux.
4. Install **Termux:Widget** (F-Droid) → add home-screen shortcuts:
   - "Compress latest photo" → `compress-image.sh`
   - "Extract MP3" → `extract-audio.sh`
   - "Merge PDFs in Downloads" → `merge-pdf.sh`
5. Share Sheet: share any file → save to `/sdcard/Download`, then run the matching shortcut from Termux:Widget; output lands back in `/sdcard/Download`.

Keep each script single-purpose and under 150 MB RSS so Android's LMK never kills it.
