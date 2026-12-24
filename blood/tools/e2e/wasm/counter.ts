// AssemblyScript: classes, arrays, a string made at run time, and a wait.
//   asc counter.ts -O2 --runtime stub --use abort= --outFile counter.wasm
@external("freemix_v1", "log") declare function log(text: usize, len: i32): void;
@external("freemix_v1", "wait") declare function wait(frames: i64): void;

class Lap {
  constructor(public name: string, public seconds: f64) {}
}

function say(text: string): void {
  const bytes = String.UTF8.encode(text);
  log(changetype<usize>(bytes), bytes.byteLength);
}

export function run(): void {
  const laps = new Array<Lap>();
  for (let i = 0; i < 5; i++) laps.push(new Lap("Lap " + (i + 1).toString(), 61.25 - <f64>i * 0.5));
  let best = laps[0];
  for (let i = 1; i < laps.length; i++) if (laps[i].seconds < best.seconds) best = laps[i];
  say(best.name + " é " + (<i32>(best.seconds * 100)).toString());
  wait(10);
  say("done " + laps.length.toString());
}
