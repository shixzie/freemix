// A headless sender and receiver on OMT's own libomtnet, for omt_interop.sh.
// The bars and tones are those of apps/freemix-omt-probe/scene.blood.
//   send NAME SECONDS WIDTH HEIGHT uyvy|uyva|p216|pa16|uyvy-i
//   receive ADDRESS SECONDS bgra|deep|preview
//   directory PORT SECONDS [ADDRESS]
//   play and watch: see Timed.cs
using System;
using System.Diagnostics;
using System.Net;
using System.Runtime.InteropServices;
using System.Threading;
using libomtnet;

static class Program
{
    public static readonly int[][] Bars = {
        new[]{235,235,235,255}, new[]{180,180,16,225}, new[]{16,180,180,195}, new[]{16,180,16,165},
        new[]{180,16,180,135}, new[]{180,16,16,105}, new[]{16,16,180,75}, new[]{16,16,16,45} };
    static readonly double[][] Tones = { new[]{1000,0.25}, new[]{500,0.5}, new[]{0.0,0}, new[]{250,0.125} };

    public static double[] Yuv(int[] c)
    {
        double r = c[0] / 255.0, g = c[1] / 255.0, b = c[2] / 255.0, y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        return new[] { 16 + 219 * y, 128 + 224 * (b - y) / 1.8556, 128 + 224 * (r - y) / 1.5748 };
    }

    static int Main(string[] a)
    {
        try
        {
            if (a[0] == "send") return Send(a[1], int.Parse(a[2]), int.Parse(a[3]), int.Parse(a[4]), a[5]);
            if (a[0] == "play") return Timed.Play(a);
            if (a[0] == "watch") return Timed.Watch(a);
            if (a[0] == "receive") return Receive(a[1], int.Parse(a[2]), a[3]);
            var server = new OMTDiscoveryServer(new IPEndPoint(a.Length > 3 ? IPAddress.Parse(a[3]) : IPAddress.Loopback, int.Parse(a[1])));
            server.StartServer();
            Console.WriteLine("ready");
            Thread.Sleep(int.Parse(a[2]) * 1000);
            server.StopServer();
            return 0;
        }
        catch (Exception e) { Console.WriteLine("reference failed: " + e); return 1; }
    }

    static unsafe int Send(string name, int seconds, int w, int h, string kind)
    {
        bool deep = kind == "p216" || kind == "pa16", alpha = kind == "uyva" || kind == "pa16", fields = kind == "uyvy-i";
        int px = w * h, size = deep ? px * (alpha ? 6 : 4) : px * (alpha ? 3 : 2);
        IntPtr picture = Marshal.AllocHGlobal(size), sound = Marshal.AllocHGlobal(1600 * 4 * 4);
        byte* d = (byte*)picture; ushort* q = (ushort*)picture; float* s = (float*)sound;
        for (int y = 0; y < h; y++) for (int x = 0; x < w; x++)
        {
            int[] bar = Bars[x * 8 / w]; double[] c = Yuv(bar); double chroma = c[1 + x % 2]; int at = y * w + x;
            if (deep) {
                q[at] = (ushort)(c[0] * 256 + 0.5); q[px + at] = (ushort)(chroma * 256 + 0.5);
                if (alpha) q[px * 2 + at] = (ushort)(bar[3] * 257);
            } else {
                d[at * 2 + 1] = (byte)(c[0] + 0.5); d[at * 2] = (byte)(chroma + 0.5);
                if (alpha) d[px * 2 + at] = (byte)bar[3];
            }
        }
        using var send = new OMTSend(name, OMTQuality.Default);
        send.SetSenderInformation(new OMTSenderInfo("Reference", "OMT", "1"));
        Console.WriteLine("ready port=" + send.Port);
        var clock = Stopwatch.StartNew();
        long n = 0, videoBytes = 0, audioBytes = 0; int peers = 0; bool program = false, preview = false;
        while (clock.ElapsedMilliseconds < seconds * 1000L)
        {
            long due = n * 1000 / 30;
            if (due > clock.ElapsedMilliseconds) { Thread.Sleep(1); continue; }
            var v = new OMTMediaFrame {
                Type = OMTFrameType.Video, Timestamp = n * 10000000 / 30, Width = w, Height = h, Stride = deep ? w * 2 : w * 2,
                Codec = (int)(deep ? (alpha ? OMTCodec.PA16 : OMTCodec.P216) : alpha ? OMTCodec.UYVA : OMTCodec.UYVY),
                Flags = (alpha ? OMTVideoFlags.Alpha : 0) | (fields ? OMTVideoFlags.Interlaced : 0),
                FrameRateN = 30, FrameRateD = 1, AspectRatio = (float)w / h, ColorSpace = OMTColorSpace.BT709, Data = picture, DataLength = size };
            videoBytes += send.Send(v);
            for (int c = 0; c < 4; c++) for (int i = 0; i < 1600; i++)
                s[c * 1600 + i] = (float)(Math.Sin((n * 1600 + i) % 48000 / 48000.0 * Tones[c][0] * 2 * Math.PI) * Tones[c][1]);
            var f = new OMTMediaFrame { Type = OMTFrameType.Audio, Timestamp = n * 10000000 / 30, Codec = (int)OMTCodec.FPA1,
                SampleRate = 48000, Channels = 4, SamplesPerChannel = 1600, Data = sound, DataLength = 1600 * 4 * 4 };
            audioBytes += send.Send(f);
            n++;
            peers = Math.Max(peers, send.Connections);
            var t = new OMTTally(); send.GetTally(0, ref t);
            program |= t.Program > 0; preview |= t.Preview > 0;
        }
        Console.WriteLine($"sent frames={n} video={videoBytes} audio={audioBytes} connections={peers} preview={preview} program={program}");
        return 0;
    }

    static unsafe int Receive(string address, int seconds, string kind)
    {
        var format = kind == "deep" ? OMTPreferredVideoFormat.UYVYorUYVAorP216orPA16 : OMTPreferredVideoFormat.BGRA;
        using var from = new OMTReceive(address, OMTFrameType.Video | OMTFrameType.Audio | OMTFrameType.Metadata, format,
            kind == "preview" ? OMTReceiveFlags.Preview : OMTReceiveFlags.None);
        from.SetTally(new OMTTally(1, 1));
        var clock = Stopwatch.StartNew();
        long pictures = 0, blocks = 0, samples = 0, last = -1; int channels = 0, rate = 0; double worst = 0; bool ordered = true; string shape = "none";
        var energy = new double[32]; var rises = new long[32]; var before = new float[32];
        while (clock.ElapsedMilliseconds < seconds * 1000L)
        {
            var m = new OMTMediaFrame();
            if (!from.Receive(OMTFrameType.Video | OMTFrameType.Audio, 20, ref m)) continue;
            if (m.Type == OMTFrameType.Video)
            {
                pictures++;
                ordered &= m.Timestamp > last; last = m.Timestamp;
                byte* d = (byte*)m.Data;
                shape = $"{m.Width}x{m.Height}@{m.FrameRateN}/{m.FrameRateD} codec={(OMTCodec)m.Codec} flags={m.Flags.ToString().Replace(" ", "")}";
                for (int bar = 0; bar < 8; bar++)
                {
                    int x = (bar * 2 + 1) * m.Width / 16, y = m.Height * 3 / 4;
                    if (m.Codec == (int)OMTCodec.BGRA)
                    {
                        byte* p = d + y * m.Stride + x * 4;
                        for (int c = 0; c < 3; c++) worst = Math.Max(worst, Math.Abs(p[2 - c] - Bars[bar][c]));
                        if (m.Flags.HasFlag(OMTVideoFlags.Alpha)) worst = Math.Max(worst, Math.Abs(p[3] - Bars[bar][3]));
                    }
                    else if (m.Codec == (int)OMTCodec.P216 || m.Codec == (int)OMTCodec.PA16)
                    {
                        double[] c = Yuv(Bars[bar]); ushort* q = (ushort*)d; int px = m.Width * m.Height; x &= ~1;
                        worst = Math.Max(worst, Math.Abs(q[y * m.Width + x] / 256.0 - c[0]));
                        worst = Math.Max(worst, Math.Abs(q[px + y * m.Width + x] / 256.0 - c[1]));
                        worst = Math.Max(worst, Math.Abs(q[px + y * m.Width + x + 1] / 256.0 - c[2]));
                        if (m.Codec == (int)OMTCodec.PA16) worst = Math.Max(worst, Math.Abs(q[px * 2 + y * m.Width + x] / 257.0 - Bars[bar][3]));
                    }
                    else worst = 999;
                }
            }
            else if (m.Type == OMTFrameType.Audio)
            {
                blocks++; channels = m.Channels; rate = m.SampleRate; samples += m.SamplesPerChannel;
                float* p = (float*)m.Data;
                for (int c = 0; c < channels; c++) for (int i = 0; i < m.SamplesPerChannel; i++)
                {
                    float v = p[c * m.SamplesPerChannel + i];
                    energy[c] += v * v; if (before[c] < 0 && v >= 0) rises[c]++; before[c] = v;
                }
            }
        }
        string tones = "";
        for (int c = 0; c < channels; c++)
            tones += (c > 0 ? "," : "") + (long)Math.Round(rises[c] * 48000.0 / samples) + ":" + (long)Math.Round(Math.Sqrt(energy[c] / samples * 2) * 1000);
        var info = from.GetSenderInformation();
        Console.WriteLine($"received pictures={pictures} shape={shape} worst={worst:0.00} ordered={ordered} blocks={blocks} rate={rate} tones={tones} sender={info?.ProductName}");
        return pictures > 0 ? 0 : 1;
    }
}
