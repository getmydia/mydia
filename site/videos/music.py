"""Writes the music of a film: music.py <server|player> <seconds> <out.wav>.

Everything is synthesised here, so the videos carry no licensed music. Each film
has a tempo, a key, four chords and an arpeggio; the rest is shared.
"""

import sys
import wave

import numpy as np

RATE = 48000
TRACKS = {
    "server": {
        "bpm": 96,
        "root": 50,
        "chords": [[0, 4, 7, 11, 14], [-3, 0, 4, 7, 12], [-7, 0, 5, 9, 16], [-5, 2, 7, 9, 14]],
        "arpeggio": [0, 2, 1, 3, 4, 2, 3, 1],
        "seed": 3,
    },
    "player": {
        "bpm": 104,
        "root": 45,
        "chords": [[0, 7, 12, 16, 19], [-4, 3, 8, 12, 20], [-7, 5, 9, 12, 17], [-2, 5, 10, 14, 17]],
        "arpeggio": [0, 1, 3, 2, 5, 3, 2, 1],
        "seed": 8,
    },
}


def seconds(length):
    return np.arange(int(length * RATE)) / RATE


def pitch(note):
    return 440 * 2 ** ((note - 69) / 12)


def tone(note, length, harmonics, attack, release):
    t = seconds(length)
    sound = sum(w * np.sin(2 * np.pi * pitch(note) * (k + 1) * t + k) for k, w in enumerate(harmonics))
    return sound * np.clip(np.minimum(1, t / attack) * np.minimum(1, (length - t) / release), 0, 1)


def pluck(note):
    t = seconds(0.9)
    sound = sum(
        w * np.sin(2 * np.pi * pitch(note) * (k + 1) * t) * np.exp(-t * (5 + 4 * k))
        for k, w in enumerate([1, 0.45, 0.2, 0.08])
    )
    return sound * np.minimum(1, t / 0.003)


def kick():
    t = seconds(0.35)
    return np.sin(2 * np.pi * (46 * t + 22 * (1 - np.exp(-t * 28)) / 6)) * np.exp(-t * 11)


def compose(track, duration):
    noise = np.random.default_rng(track["seed"])
    length = int(duration * RATE)
    dry = np.zeros((length + RATE * 4, 2))
    wet = np.zeros_like(dry)  # what goes through the reverb
    beat = 60 / track["bpm"]
    arpeggio = track["arpeggio"]

    def add(bus, at, sound, pan, gain):
        start = int(at * RATE)
        sound = sound[: max(0, len(bus) - start)]
        bus[start : start + len(sound), 0] += sound * gain * np.sqrt((1 - pan) / 2)
        bus[start : start + len(sound), 1] += sound * gain * np.sqrt((1 + pan) / 2)

    def hat(decay):
        t = seconds(0.09)
        return np.diff(noise.normal(size=len(t)), 2, append=[0, 0]) * np.exp(-t * decay)

    for bar in range(int(np.ceil(duration / (4 * beat)))):
        at = bar * 4 * beat
        bass, *chord = [track["root"] + step for step in track["chords"][bar % len(track["chords"])]]
        full = bar >= 2  # the beat joins after two bars and leaves before the end
        ending = at > duration - 4.2
        for note in chord:
            for detune, pan in ((-0.06, -0.7), (0.06, 0.7)):
                add(wet, at, tone(note + detune, 4 * beat + 0.9, [1, 0.5, 0.28, 0.14, 0.07], 0.7, 0.9), pan, 0.032)
        if bar >= 1:
            add(dry, at, tone(bass - 12, 4 * beat, [1, 0.35, 0.1], 0.03, 0.3), 0, 0.15)
        for step in range(0, 16, 1 if full else 2):
            if ending and step % 4:
                continue
            degree = arpeggio[(step + bar) % len(arpeggio)]
            octave, index = divmod(degree, len(chord))
            sound = pluck(chord[index] + 12 + 12 * octave)
            volume = (0.8 + 0.2 * (step % 4 == 0)) * (1 if full else 0.6)
            pan = np.sin(step * 1.7) * 0.5
            start = at + step * beat / 4
            add(dry, start, sound, pan, 0.05 * volume)
            add(wet, start, sound, -pan, 0.05 * volume)
            add(wet, start + beat * 0.75, sound, pan, 0.022 * volume)
        if full and not ending:
            for count in range(4):
                add(dry, at + count * beat, kick(), 0, 0.34)
                add(dry, at + (count + 0.5) * beat, hat(60), 0.2, 0.011)
                add(dry, at + (count + 0.25) * beat, hat(110), -0.3, 0.005)
                add(dry, at + (count + 0.75) * beat, hat(110), 0.3, 0.005)

    # Reverb: convolution with softened, decaying noise.
    t = seconds(2.4)
    room = noise.normal(size=(len(t), 2)) * np.exp(-t * 2.6)[:, None]
    room = np.stack([np.convolve(side, np.ones(9) / 9, "same") for side in room.T], axis=1)
    room /= np.sqrt((room**2).sum(0))
    size = 1 << int(np.ceil(np.log2(len(wet) + len(room))))
    reverb = np.fft.irfft(np.fft.rfft(wet, size, 0) * np.fft.rfft(room, size, 0), size, 0)

    mix = (dry + wet * 0.8 + reverb[: len(wet)] * 0.8)[:length]
    t = np.arange(length) / RATE
    mix *= (np.minimum(1, t / 0.6) * np.clip((duration - t) / 2.2, 0, 1))[:, None]
    return np.tanh(mix / np.abs(mix).max() * 1.25) * 0.72


if __name__ == "__main__":
    name, duration, out = sys.argv[1:]
    samples = compose(TRACKS[name], float(duration))
    with wave.open(out, "wb") as file:
        file.setnchannels(2)
        file.setsampwidth(2)
        file.setframerate(RATE)
        file.writeframes((samples * 32767).astype("<i2").tobytes())
