// The last thing before the ear: nothing leaves louder than -1 dBFS, whatever
// the volume. It turns down at once and comes back slowly. From fohmixer and
// iemmixer.
const CEILING = 10 ** (-1 / 20);
const RELEASE_S = 0.05;

class ListenLimiter extends AudioWorkletProcessor {
  constructor() {
    super();
    this.gain = 1;
    this.release = Math.exp(-1 / (RELEASE_S * sampleRate));
  }

  process([input], [output]) {
    // Without a sound its output stays silent.
    if (input.length === 0) return true;
    for (let i = 0; i < input[0].length; i++) {
      const peak = Math.max(...input.map((side) => Math.abs(side[i])));
      const target = peak > CEILING ? CEILING / peak : 1;
      this.gain = target < this.gain ? target : target + (this.gain - target) * this.release;
      output.forEach((side, c) => {
        side[i] = (input[c] ?? input[0])[i] * this.gain;
      });
    }
    return true;
  }
}

registerProcessor("listen-limiter", ListenLimiter);
