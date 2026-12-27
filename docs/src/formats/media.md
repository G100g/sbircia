# Video and audio

## Video

Any video GStreamer can play. Playback starts right away; the controls appear when you move
the mouse. The subtitle shows the length and the resolution.

| Key | Action |
|---|---|
| k / p | play / pause |
| j / l | back / forward 10 seconds |
| Shift+← / Shift+→ | back / forward 5 seconds |
| Home | back to the start |
| m | mute |

The plain arrows still move through the files in Nautilus. Playback stops when you move to
another file or close the preview.

## Audio

![A song in sbircia](../images/audio.png)

MP3, FLAC, Ogg Vorbis, Opus, AAC and ALAC, WAV, AIFF, Monkey's Audio, WavPack, DSD: whatever
GStreamer plays.

- **Cover, title, artist, album, year**, and a line with the format: codec, sample rate, bit
  depth, channels, bitrate.
- **Waveform** of the whole track, drawn while the file is decoded. Click or drag on it to
  seek. It is scaled to the track's peak, so quiet recordings stay readable.
- The **ⓘ info** button lists every tag (track, disc, genre, composer, BPM, key, label,
  ISRC, ReplayGain, encoder, comment) and the tag formats in the file, and the **loudness**
  (EBU R128): integrated LUFS, loudness range and true peak. A true peak above −1 dBTP is
  highlighted: the track will likely clip once encoded to a lossy format.

The keys are the same as for video.

Tags are read with `lofty`; the waveform and the loudness come from decoding the file with
GStreamer and `ebur128`, in a worker thread. A 40-second FLAC is analysed in well under a
second.
