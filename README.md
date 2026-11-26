# dahdit

Decode Morse code from a WAV recording. dahdit finds the keyed tone, measures the speed and
reads the letters. It copes with noise, fading, Farnsworth spacing, speed that wanders and
uneven hand-sent timing, and when it misreads something it can show you the timing evidence
behind every letter. It also turns text into Morse audio, which is how its tests produce
recordings with known content.

```console
$ dahdit encode "CQ CQ DE TEST K" -o cq.wav
$ dahdit decode cq.wav
CQ CQ DE TEST K
```

## Why

Morse turns up as audio more often than as dots and dashes: a CTF challenge hides its flag in
a WAV file, practice material comes in Farnsworth timing, a recording off the air arrives at
whatever speed the sender liked. The usual tools are a web page you upload the file to, or a
modem program built around a live receiver and a waterfall display. dahdit is one command that
reads a file and prints text, says what it measured, and when it gets a letter wrong, shows the
timings that led it there.

## Install

```console
$ cargo install --git https://github.com/mangodistro/dahdit
```

Or clone the repository and run `cargo build --release`; the binary is `target/release/dahdit`.
There are no dependencies outside the Rust standard library. Built and tested with Rust 1.97.

## Usage

### Decoding

`dahdit decode FILE` prints the text. `-v` adds what it measured, on standard error:

```console
$ dahdit encode "PACK MY BOX WITH FIVE DOZEN LIQUOR JUGS" --wpm 18 --farnsworth 8 --snr -3 -o practice.wav
$ dahdit decode -v practice.wav
tone      599.7 Hz
speed     18.0 wpm characters, 7.8 wpm overall (Farnsworth spacing)
filter    30.0 ms
contrast  15 dB
read      96 marks as 32 characters
PACK MY BOX WITH FIVE DOZEN LIQUOR JUGS
```

`filter` is the length of the smoothing filter it settled on (see below) and `contrast` is how
far the tone stands above the noise floor after filtering. The file was sent at 8 wpm overall
and dahdit measured 7.8, because noise makes gaps come out slightly long.

`--trace` prints every character with its element lengths in dits, which is how to find out
why something decoded wrongly. Here, sloppy timing (16% random error on every element) turned
an L into a W:

```console
$ dahdit encode "GOOD SIGNAL HERE" --wpm 16 --jitter 16 --seed 10 -o hand.wav
$ dahdit decode --trace hand.wav
  time  char  code  marks            gaps inside  gap after
 0.301  G     --.   2.7 3.4 1.0      0.6 0.7      2.8
 1.180  O     ---   2.9 2.8 2.7      0.9 1.0      3.7
 2.272  O     ---   4.3 2.6 3.7      0.7 1.4      2.6
 3.430  D     -..   2.7 0.9 1.1      1.3 0.9      6.8 word
 4.454  S     ...   1.0 1.2 0.8      1.0 1.1      2.4
 5.007  I     ..    1.3 1.0          0.9          3.3
 5.480  G     --.   2.4 2.6 0.9      1.1 0.7      3.3
 6.282  N     -.    2.7 1.2          1.1          3.6
 6.924  A     .-    0.8 2.2          1.0          3.4
 7.478  W     .--   1.1 4.1 2.7      0.9 1.2      7.2 word
 8.725  H     ....  1.0 1.3 1.2 1.1  0.8 0.8 1.1  3.6
 9.537  E     .     1.1                           2.7
 9.833  R     .-.   1.0 2.5 1.1      1.0 0.7      2.2
10.510  E     .     0.9

GOOD SIGNAW HERE
```

L is `.-..`. The jitter squeezed the gap between its last two dits to almost nothing, so they
arrived as one 2.7-dit mark, which is a dah. A character marked `*` was split out of a code that
is not in the table (see design decisions); a code that could not be repaired is printed in
brackets, like `[..--]`.

Some recordings cannot be read from timing alone. Three dahs separated by letter gaps are three
equal marks with gaps as long as the marks, which is exactly an S sent three times slower.
`--wpm` settles it:

```console
$ dahdit encode "TTT" -o ttt.wav
$ dahdit decode ttt.wav
S
$ dahdit decode --wpm 20 ttt.wav
TTT
```

`--tone HZ` skips the tone search. Use it when a recording holds more than one signal: dahdit
otherwise takes the one that stands out most from its neighbouring frequencies.

`--text` reads dots and dashes instead of audio. Letters are separated by spaces and words by
`/` or `|`; if neither appears, two or more spaces separate words. `·` `•` `−` `–` `—` and `_`
are accepted too.

```console
$ echo '-- --- .-. ... . / -.-. --- -.. .' | dahdit decode --text
MORSE CODE
```

A file name of `-`, or none with input piped in, reads standard input:

```console
$ dahdit encode "HELLO" -o - | dahdit decode -
HELLO
```

### Encoding

Without `-o`, `encode` prints dots and dashes:

```console
$ dahdit encode "SOS, what now?"
... --- ... --..-- / .-- .... .- - / -. --- .-- ..--..
```

With `-o FILE` (or `-o -` for standard output) it writes a 16-bit mono WAV file. Edges rise and
fall over 5 ms by default, so the audio does not click.

| option | default | meaning |
|---|---|---|
| `--wpm N` | 20 | character speed; a dit lasts 1.2/N seconds |
| `--farnsworth N` | off | stretch the gaps so the overall speed is N wpm |
| `--tone HZ` | 600 | tone frequency |
| `--rate HZ` | 8000 | sample rate |
| `--rise MS` | 5 | edge rise and fall time |
| `--snr DB` | off | add white noise at this signal-to-noise ratio, measured in 2500 Hz |
| `--jitter PCT` | 0 | random error on each element's length, as a standard deviation |
| `--drift N` | off | change the character speed steadily to N wpm by the end |
| `--seed N` | 1 | seed for `--snr` and `--jitter`; the same seed gives the same file |

Prosigns go in angle brackets and are sent with no letter gaps: `<SK>`, `<AR>`, `<BT>`.
`dahdit table` lists every symbol it knows: letters, digits, the ITU punctuation, `! & ; _ $`,
`É`, and the prosigns `<SK> <SOS> <HH> <VE> <KA>`.

```console
$ dahdit table | head -2
A     .-         B     -...       C     -.-.       D     -..        E     .
F     ..-.       G     --.        H     ....       I     ..         J     .---
```

### Exit status

0 on success. 1 when the input cannot be used: an unreadable file, something that is not a WAV
file, no keyed tone, or text with characters Morse cannot send. 2 for a usage error.

```console
$ dahdit decode notes.txt
dahdit: notes.txt: not a WAV file (no RIFF/WAVE header)
$ echo $?
1
$ dahdit encode "50% off"
dahdit: no Morse code for '%'
$ dahdit decode --wpm fast cq.wav
dahdit: --wpm needs a number, not 'fast'
Try 'dahdit --help' for more information.
```

## Measured accuracy

Character error rate against signal-to-noise ratio, from random five-character groups (letters
and digits, no words to guess from). Each cell is 1000 characters: 20 recordings with different
noise. Errors are counted as edit distance between sent and decoded text, so a rate above 100%
means the decoder printed more wrong characters than were sent; noise was turning into letters.

| SNR in 2500 Hz (dB) | 12 wpm | 20 wpm | 30 wpm |
|---:|---:|---:|---:|
| 0 | 0.0% | 0.0% | 0.0% |
| -3 | 0.0% | 0.0% | 0.0% |
| -6 | 0.0% | 0.3% | 9.3% |
| -8 | 1.6% | 13.1% | 47.5% |
| -10 | 10.9% | 54.3% | 136.6% |
| -12 | 41.4% | 143.2% | 168.6% |

Reproduce it with `cargo run --release --example sweep -- 12,20,30 0,-3,-6,-8,-10,-12 20`.
Faster code needs a stronger signal because each element carries less energy: going from 12 to
20 wpm, or from 20 to 30, costs about 2 dB. At 20 wpm, copy is clean down to about -6 dB. The
tone itself is found to within 2 Hz even at -18 dB (six recordings of 35 seconds, six different
noise seeds), so the limit is in reading the elements, not in finding the signal.

The test suite also decodes, exactly: 5 to 60 wpm; sample rates from 8 to 48 kHz; tones from
440 Hz to 2.9 kHz; hard-keyed edges; 18 wpm characters at 6 wpm overall; 12% timing jitter;
speed drifting from 10 to 40 wpm, or from 40 to 10, within one sentence; a 16 dB fade; a steady
carrier at three times the amplitude of the Morse tone; a 4-second pause between transmissions;
and a 44.1 kHz stereo float file with the signal in one channel. A 149-second recording at
44.1 kHz decodes in about 1.3 seconds.

## Design decisions

**Find the tone by its keying, not its loudness.** Every frequency is scored by its average
power over the recording against the frequencies around it, which picks out a tone buried in
each individual frame, and copes with noise that is louder in some bands than others. A
frequency also has to show keying: its quiet frames must be well below its loud ones, so a
steady carrier or whistle cannot win however loud it is. The first version scored each
frequency by the spread between its loud and quiet frames, compared against the median over
the whole spectrum. That gave up at -12 dB with "no keyed tone found" because one frame's worth
of noise hides a weak tone; averaging over the recording does not. The second version had its
own hole, found by a test: on input with no noise at all, a steady tone computed in single
precision wobbles enough to leave faint spurs, and against an otherwise empty spectrum one of
them stood out from its neighbours by a factor of 6000 and was decoded as an E. A candidate now
also has to be within 40 dB of the strongest frequency, which those spurs are not. The cost is
that a Morse signal more than 40 dB below some other sound is not found without `--tone`.

**One mix-down, a ladder of filters, then a filter one dit long.** The tone is shifted to 0 Hz
once, and its amplitude envelope is taken through a triangular smoothing filter. The filter
length is the central trade-off: each doubling halves the noise let through, but a filter much
longer than a dit smears dits into the gaps around them. The right length depends on the speed,
and the speed is what is being measured. So dahdit decodes with nine filter lengths from 3 to
65 ms, keeps the best-fitting result among those no longer than 0.75 of the dit they measured,
and decodes once more with a filter exactly one dit long. The 0.75 rule matters: a filter wide
enough to merge the elements of a letter measures a "dit" at least three real dits long, and
0.75 of that is still shorter than the filter, so a merging filter can never vouch for itself.
With only the ladder, 20 wpm at -6 dB lost 12% of characters; the one-dit second pass brought
that to 0.3%. A filter 1.25 dits long was worse again (6%), because the edges blur. The cost is
running the whole pipeline ten times, about 1% of real time.

**Exact clustering rather than fixed thresholds.** Nearly every decision here is "which of two
groups does this length belong to": tone or silence, dit or dah, gap inside a letter or between
letters. In one dimension the best split into two groups is always a cut point in the sorted
values, so dahdit tries every cut using prefix sums and takes the exact optimum, with none of
k-means' random starts and runs that settle somewhere worse. Lengths are clustered on a log
scale, because the question is about ratios: a dah is three dits whether a dit is 40 ms or
120 ms. The dit length is a running median over the 25 nearest marks rather than one number for
the file, so code that speeds up is still split correctly. Tested from 8 to 45 wpm within one
sentence; from 6 to 50 it falls apart.

**Letter and word gaps from a one-parameter fit.** Standard timing puts letter gaps at 3 dits
and word gaps at 7. Farnsworth timing stretches both, but keeps the ratio, so the question is
one number L: letter gaps near L, word gaps near 7L/3. dahdit tries each plausible L and scores
how far every gap lies from the nearer of the two, with a cap so that a long pause or a stray
gap costs a fixed amount. The first approach split the long gaps in two, kept the lower group and
repeated while the groups stayed distinct, expecting to end on the letter gaps. At -6 dB a single
noisy gap of 1.8 dits formed a group of its own below the letter gaps, the split went one step
too far, and every letter gap was read as a word gap: `T H E Q U I C K B R O W N`. The capped fit
is not moved by one stray gap. Its blind spot is genuine ambiguity: a single word in Farnsworth
timing has exactly the gaps of single-letter words in standard timing, and dahdit prefers
standard timing.

**Time each edge where the envelope crosses the threshold.** The threshold sits halfway between
the noise floor and the tone level, measured in 2-second windows so that a fading signal keeps a
fitting threshold. A little hysteresis decides whether the envelope has really changed state,
but the edge is timed at the threshold crossing itself, interpolated between samples, so element
lengths are not biased by the hysteresis. This is where the worst bug was. Because the threshold
is interpolated between windows, it moves slightly from sample to sample, and the crossing test
compared the previous sample with the current sample's threshold. When the envelope sat right on
the threshold, a crossing could slip through unseen and the interval ended at a stale time,
before it started; the glitch filter then deleted it, and a whole dit vanished from a recording
at -3 dB, where nothing should be lost. It made the one-dit filter look harmful, and what is now
the biggest single improvement in the decoder was nearly dropped because of it. Each sample is
now compared with its own threshold, and a property test checks on random noisy, fading
envelopes that every interval starts before it ends.

**Remove glitches shortest first.** After thresholding, any mark or gap shorter than half the
filter length is merged into its neighbours, smallest first, using a heap. With a 20 ms filter,
a dah with two 2 ms dropouts around 6 ms of surviving tone is mended by closing the dropouts;
deleting the 6 ms piece first would leave a 10 ms hole that splits the dah in two.

**Split run-together letters only on evidence.** When a code is not in the table, the usual
cause is two letters sent with too short a gap between them. dahdit splits the code at the
longest internal gap that leaves real symbols on both sides, provided that gap is at least 1.25
dits, noticeably longer than a gap inside a letter. Otherwise it prints the code in brackets
rather than guess. The cost is that some merges cannot be seen at all: A and N run together
are `.--.`, a perfectly good P.

**Define SNR in 2500 Hz.** `--snr` sets the ratio of tone power to the noise power in a 2500 Hz
bandwidth, the convention of weak-signal amateur radio software, rather than to all the noise
in the file. White noise spreads over the whole band up to half the sample rate, so a ratio
against total noise would mean something different at 8 kHz and at 48 kHz. Defined this way, the
same `--snr` gives the same difficulty at any sample rate.

## Limitations

- One signal at a time. With several, pick one with `--tone`.
- No language model. A misread element is a wrong letter; nothing guesses what word was meant.
- Timing beyond about 15% random error per element: dits, dahs and the gap kinds overlap and
  letters split or merge (see the trace above, at 16%).
- WAV only: integer PCM (8, 16, 24, 32 bit) or float (32, 64 bit), any channel count. No
  A-law, mu-law or RF64, and no compressed formats; convert those first.
- The whole recording is held in memory, about 65 MB for 2.5 minutes at 44.1 kHz.

## License

MIT. See [LICENSE](LICENSE).
