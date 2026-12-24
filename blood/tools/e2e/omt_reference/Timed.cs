// The timed half of the reference peer: `play` and `watch`, for the daemon scripts.
//   play NAME [seconds= w= h= rate=60/1 kind=uyvy|uyvy-i|p216 channels= hz= flash=SECONDS drift=PPM detail=1]
//   watch ADDRESS [seconds= format=bgra|deep preview=1 say=XML]
// The top 32 rows hold 32 black or white blocks: a frame number and the Unix
// time in ms, 16 bits each, so whoever sees the picture knows what was lost and
// how old it is. Every `flash` seconds the middle turns white for one frame
// while 1 kHz sounds for 50 ms, both beginning at the same timestamp. Below it
// are sixteen flat fields, each one 10-bit code lighter than the last.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.Runtime.InteropServices;
using System.Threading;
using libomtnet;

static class Timed
{
    static string Option(string[] a, string name, string other)
    {
        foreach (string s in a) if (s.StartsWith(name + "=")) return s.Substring(name.Length + 1);
        return other;
    }
    static int Number(string[] a, string name, int other) => int.Parse(Option(a, name, other.ToString()));
    static long Unix() => DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
    static void Say(string s) { Console.WriteLine(s); Console.Out.Flush(); }

    // Luma of row 0..31: what the 32 bits say.
    static uint Bits(long frame) => (uint)((frame & 0xffff) << 16) | (uint)(Unix() & 0xffff);

    public static unsafe int Play(string[] a)
    {
        int seconds = Number(a, "seconds", 10), w = Number(a, "w", 1280), h = Number(a, "h", 720), channels = Number(a, "channels", 2);
        int hz = Number(a, "hz", 48000), flash = Number(a, "flash", 0), drift = Number(a, "drift", 0);
        string[] r = Option(a, "rate", "30/1").Split('/'); long num = long.Parse(r[0]), den = long.Parse(r[1]);
        string kind = Option(a, "kind", "uyvy"); bool deep = kind == "p216", fields = kind == "uyvy-i";
        int px = w * h, size = deep ? px * 4 : px * 2, most = (int)(hz * den / num) + 2;
        IntPtr picture = Marshal.AllocHGlobal(size), sound = Marshal.AllocHGlobal(most * channels * 4);
        byte* d = (byte*)picture; ushort* q = (ushort*)picture; float* s = (float*)sound;
        void Luma(int x, int y, int code) { if (deep) q[y * w + x] = (ushort)(code * 256); else d[(y * w + x) * 2 + 1] = (byte)code; }
        void Block(int x0, int x1, int y0, int y1, int code) { for (int y = y0; y < y1; y++) for (int x = x0; x < x1; x++) Luma(x, y, code); }
        for (int y = 0; y < h; y++) for (int x = 0; x < w; x++)
        {
            double[] c = Program.Yuv(Program.Bars[x * 8 / w]); bool ramp = y >= h * 9 / 16 && y < h * 5 / 8, plain = y < 32 || ramp || (y >= h / 4 && y < h / 2 && x >= w / 4 && x < w * 3 / 4);
            double chroma = plain ? 128 : c[1 + x % 2], luma = ramp ? 64 + x * 16 / w / 4.0 : plain ? 16 : c[0];
            if (deep) { q[y * w + x] = (ushort)(luma * 256); q[px + y * w + x] = (ushort)(chroma * 256 + 0.5); }
            else { d[(y * w + x) * 2 + 1] = (byte)(luma + 0.5); d[(y * w + x) * 2] = (byte)(chroma + 0.5); }
        }
        // Noise at the bottom, for frames as large as a camera's.
        if (Number(a, "detail", 0) == 1) { var dice = new Random(7); for (int y = h * 13 / 16; y < h; y++) for (int x = 0; x < w; x++) Luma(x, y, 64 + dice.Next(96)); }
        using var send = new OMTSend(a[1], OMTQuality.Default);
        send.SetSenderInformation(new OMTSenderInfo("Reference", "OMT", "1"));
        Say($"ready port={send.Port} name={send.Address}");
        var clock = Stopwatch.StartNew();
        long n = 0, samples = 0, late = 0, beep = -1; int peers = -1; string tally = ""; bool lit = false; double slow = 0;
        while (clock.ElapsedMilliseconds < seconds * 1000L)
        {
            double now = clock.Elapsed.TotalSeconds * (1 + drift / 1e6), due = (double)n * den / num;
            if (due > now) { Thread.Sleep(due - now > 0.002 ? 1 : 0); goto listen; }
            if (now - due > (double)den / num) late++;
            uint bits = Bits(n);
            for (int b = 0; b < 32; b++) Block(b * w / 32, (b + 1) * w / 32, 0, 32, (bits >> (31 - b) & 1) != 0 ? 235 : 16);
            bool on = flash > 0 && n * den % (flash * num) < den && n > 0;
            if (on && !lit) beep = samples;
            if (on != lit) { Block(w / 4, w * 3 / 4, h / 4, h / 2, on ? 235 : 16); lit = on; }
            long stamp = n * 10000000 * den / num;
            var v = new OMTMediaFrame { Type = OMTFrameType.Video, Timestamp = stamp, Width = w, Height = h, Stride = w * 2,
                Codec = (int)(deep ? OMTCodec.P216 : OMTCodec.UYVY), Flags = fields ? OMTVideoFlags.Interlaced : 0,
                FrameRateN = (int)num, FrameRateD = (int)den, AspectRatio = (float)w / h, ColorSpace = OMTColorSpace.BT709, Data = picture, DataLength = size };
            double before = clock.Elapsed.TotalMilliseconds; send.Send(v); slow = Math.Max(slow, clock.Elapsed.TotalMilliseconds - before);
            long end = (n + 1) * hz * den / num; int count = (int)(end - samples);
            for (int c = 0; c < channels; c++) for (int i = 0; i < count; i++)
            {
                double t = (double)(samples + i) / hz, v0;
                if (flash > 0) { long into = samples + i - beep; v0 = beep >= 0 && into < hz / 20 ? Math.Cos((double)into / hz * 1000 * 2 * Math.PI) * 0.5 : 0; }
                else v0 = Math.Sin(t * 250 * (c + 1) * 2 * Math.PI) * 0.25;
                s[c * count + i] = (float)v0;
            }
            send.Send(new OMTMediaFrame { Type = OMTFrameType.Audio, Timestamp = samples * 10000000 / hz, Codec = (int)OMTCodec.FPA1, SampleRate = hz,
                Channels = channels, SamplesPerChannel = count, Data = sound, DataLength = count * channels * 4 });
            samples = end; n++;
        listen:
            var t2 = new OMTTally(); send.GetTally(0, ref t2); string said = $"preview={t2.Preview > 0} program={t2.Program > 0}";
            if (said != tally) { tally = said; Say($"tally {said} at={clock.ElapsedMilliseconds}"); }
            if (send.Connections != peers) { peers = send.Connections; Say($"connections={peers} at={clock.ElapsedMilliseconds}"); }
            var text = new OMTMediaFrame();
            while (send.Receive(0, ref text))
            {
                string xml = Marshal.PtrToStringUTF8(text.Data, text.DataLength).TrimEnd('\0');
                Say("heard " + xml);
                // A camera that says yes: VISCA's ACK and completion, in one text each.
                int at = xml.IndexOf("Sequence=\"");
                if (xml.StartsWith("<OMTPTZ") && xml.Contains("Command=") && at > 0)
                {
                    string number = xml.Substring(at + 10, xml.IndexOf('"', at + 10) - at - 10);
                    bool asks = xml.Contains("Command=\"8109");
                    foreach (string reply in asks ? new[] { "90500001000000020000FF" } : new[] { "9041FF", "9051FF" })
                        Text(send, $"<OMTPTZ Protocol=\"VISCA\" Sequence=\"{number}\" Reply=\"{reply}\" />");
                }
            }
        }
        var stats = send.GetVideoStatistics();
        Say($"played frames={n} late={late} slowest={slow:0.0} bytes={stats.BytesSent} dropped={stats.FramesDropped} encode={(stats.Frames > 0 ? (double)stats.CodecTime / stats.Frames : 0):0.00}");
        return 0;
    }

    static void Text(OMTSend send, string xml)
    {
        byte[] b = System.Text.Encoding.UTF8.GetBytes(xml); IntPtr p = Marshal.AllocHGlobal(b.Length); Marshal.Copy(b, 0, p, b.Length);
        send.Send(new OMTMediaFrame { Type = OMTFrameType.Metadata, Data = p, DataLength = b.Length });
        Marshal.FreeHGlobal(p);
    }

    static double At(List<double> sorted, double part) => sorted.Count == 0 ? -1 : sorted[(int)Math.Min(sorted.Count - 1, sorted.Count * part)];

    public static unsafe int Watch(string[] a)
    {
        int seconds = Number(a, "seconds", 10); bool deep = Option(a, "format", "bgra") == "deep";
        using var from = new OMTReceive(a[1], OMTFrameType.Video | OMTFrameType.Audio | OMTFrameType.Metadata,
            deep ? OMTPreferredVideoFormat.UYVYorUYVAorP216orPA16 : OMTPreferredVideoFormat.BGRA,
            Option(a, "preview", "0") == "1" ? OMTReceiveFlags.Preview : OMTReceiveFlags.None);
        string quality = Option(a, "quality", ""); if (quality != "") from.SetSuggestedQuality(Enum.Parse<OMTQuality>(quality));
        from.SetTally(new OMTTally(0, Number(a, "program", 1)));
        var clock = Stopwatch.StartNew(); double[] y8 = Program.Bars.Select(b => Program.Yuv(b)[0]).ToArray();
        long pictures = 0, blocks = 0, samples = 0, missed = 0, repeats = 0, back = 0, last = -1, quiet = 0; int channels = 0, rate = 0; double worst = 0, gap = 0, seen = -1;
        string shape = "none"; int levels10 = 0; var ages = new List<double>(); var head = new List<double>(); var tail = new List<double>(); bool lit = false, loud = false;
        var flashes = new List<double>(); var beeps = new List<double>(); var levels = new double[64]; var rises = new long[64]; var before = new float[64]; long lastStamp = -1;
        while (clock.ElapsedMilliseconds < seconds * 1000L)
        {
            var m = new OMTMediaFrame();
            if (!from.Receive(OMTFrameType.Video | OMTFrameType.Audio | OMTFrameType.Metadata, 20, ref m)) continue;
            double now = clock.Elapsed.TotalMilliseconds;
            if (m.Type == OMTFrameType.Metadata) { Say("heard " + Marshal.PtrToStringUTF8(m.Data, m.DataLength).TrimEnd('\0')); continue; }
            if (m.Type == OMTFrameType.Video)
            {
                pictures++; if (seen >= 0) { gap = Math.Max(gap, now - seen); if (now - seen > 300) Say($"resumed after={now - seen:0} at={now:0}"); } else Say($"first at={now:0}");
                seen = now; if (m.Timestamp <= lastStamp) back++; lastStamp = m.Timestamp;
                shape = $"{m.Width}x{m.Height}@{m.FrameRateN}/{m.FrameRateD} codec={(OMTCodec)m.Codec} flags={m.Flags.ToString().Replace(" ", "")}";
                byte* d = (byte*)m.Data; bool bgra = m.Codec == (int)OMTCodec.BGRA, words = m.Codec == (int)OMTCodec.P216 || m.Codec == (int)OMTCodec.PA16;
                // Green stands for luma in the grey blocks.
                double Light(int x, int y) => bgra ? d[y * m.Stride + x * 4 + 1] : words ? (((ushort*)d)[y * m.Width + x] / 256.0 - 16) * 255 / 219 : (d[y * m.Stride + x * 2 + 1] - 16) * 255.0 / 219;
                uint bits = 0; int high = 32 * m.Height / Math.Max(1, Number(a, "h", m.Height)) / 2; bool clear = true;
                for (int b = 0; b < 32; b++) { double v = Light((b * 2 + 1) * m.Width / 64, high); clear &= v < 60 || v > 195; bits = bits << 1 | (v > 128 ? 1u : 0u); }
                if (clear)
                {
                    long number = bits >> 16;
                    if (last >= 0) { long step = (number - last) & 0xffff; if (step == 0) repeats++; else if (step < 0x8000) missed += step - 1; else last = -1; }
                    last = number;
                    double age = (Unix() - (bits & 0xffff)) & 0xffff; ages.Add(age);
                    if (now < 60000) head.Add(age); if (now > seconds * 1000.0 - 60000) tail.Add(age);
                }
                if (words) { var codes = new HashSet<int>(); for (int k = 0; k < 16; k++) codes.Add(((ushort*)d)[m.Height * 19 / 32 * m.Width + (k * 2 + 1) * m.Width / 32] + 32 >> 6); levels10 = Math.Max(levels10, codes.Count); }
                bool on = Light(m.Width / 2, m.Height * 3 / 8) > 128; if (on && !lit) flashes.Add(m.Timestamp / 10000.0); lit = on;
                if (bgra) for (int bar = 0; bar < 8; bar++) for (int c = 0; c < 3; c++)
                    worst = Math.Max(worst, Math.Abs(d[m.Height * 3 / 4 * m.Stride + (bar * 2 + 1) * m.Width / 16 * 4 + 2 - c] - Program.Bars[bar][c]));
                if (!bgra) for (int bar = 0; bar < 8; bar++) worst = Math.Max(worst, Math.Abs(Light((bar * 2 + 1) * m.Width / 16, m.Height * 3 / 4) - (y8[bar] - 16) * 255 / 219));
                continue;
            }
            blocks++; channels = m.Channels; rate = m.SampleRate; float* p = (float*)m.Data;
            for (int i = 0; i < m.SamplesPerChannel; i++)
            {
                for (int c = 0; c < channels && c < 64; c++) { float v = p[c * m.SamplesPerChannel + i]; levels[c] += v * v; if (before[c] < 0 && v >= 0) rises[c]++; before[c] = v; }
                bool on = Math.Abs(p[i]) > 0.1f; if (on) { if (!loud) beeps.Add(m.Timestamp / 10000.0 + i * 1000.0 / rate); loud = true; quiet = 0; } else if (++quiet > rate / 10) loud = false;
            }
            samples += m.SamplesPerChannel;
        }
        // Each beep against the nearest flash. Above zero: the sound is late.
        var apart = new List<double>(); foreach (double b in beeps) { double near = flashes.Count == 0 ? 1e9 : flashes.OrderBy(f => Math.Abs(f - b)).First(); if (Math.Abs(near - b) < 500) apart.Add(b - near); }
        apart.Sort(); ages.Sort(); head.Sort(); tail.Sort();
        string tones = ""; for (int c = 0; c < channels && c < 64; c++) tones += (c > 0 ? "," : "") + (samples > 0 ? Math.Round(rises[c] * (double)rate / samples) : 0) + ":" + Math.Round(Math.Sqrt(levels[c] / Math.Max(1, samples) * 2) * 1000);
        var stats = from.GetVideoStatistics();
        Say($"watched pictures={pictures} shape={shape} missed={missed} repeats={repeats} backwards={back} worst={worst:0.0} longest={gap:0} age={At(ages, 0.5):0}/{At(ages, 0.99):0}/{At(ages, 1):0} first={At(head, 0.5):0} final={At(tail, 0.5):0} "
            + $"sync={(apart.Count > 0 ? $"{At(apart, 0):0.0}/{At(apart, 0.5):0.0}/{At(apart, 1):0.0}" : "none")} beats={apart.Count} levels={levels10} blocks={blocks} rate={rate} channels={channels} tones={tones} bytes={stats.BytesReceived} frames={stats.Frames} dropped={stats.FramesDropped}");
        return pictures > 0 ? 0 : 1;
    }
}
