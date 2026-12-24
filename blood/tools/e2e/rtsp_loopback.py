"""Plays one MPEG-TS file to each RTSP client on loopback, over the RTSP connection itself (RTP/AVP/TCP)."""
import socket, struct, sys, threading, time

SDP = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=x\r\nt=0 0\r\nm=video 0 RTP/AVP 33\r\na=control:track\r\n"


def serve(conn, media):
    text, playing = b"", False
    while not playing:
        while b"\r\n\r\n" not in text:
            more = conn.recv(4096)
            if not more:
                return
            text += more
        head, text = text.split(b"\r\n\r\n", 1)
        lines = head.decode().split("\r\n")
        print(lines[0], file=sys.stderr, flush=True)
        verb = lines[0].split(" ")[0]
        fields = {k.strip().lower(): v.strip() for k, v in (x.split(":", 1) for x in lines[1:])}
        extra, body, status = "", "", "200 OK"
        if verb == "OPTIONS":
            extra = "Public: OPTIONS, DESCRIBE, SETUP, PLAY, TEARDOWN\r\n"
        elif verb == "DESCRIBE":
            body = SDP
            extra = "Content-Type: application/sdp\r\n"
        elif verb == "SETUP":
            if "TCP" in fields.get("transport", ""):
                extra = "Transport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n"
            else:
                status = "461 Unsupported Transport"
        elif verb == "PLAY":
            playing = True
        conn.sendall(f"RTSP/1.0 {status}\r\nCSeq: {fields['cseq']}\r\nSession: 1\r\n{extra}Content-Length: {len(body)}\r\n\r\n{body}".encode())
    size = 7 * 188
    for n, at in enumerate(range(0, len(media), size)):
        rtp = struct.pack(">BBHII", 0x80, 33, n & 0xFFFF, n * 900, 7) + media[at:at + size]
        conn.sendall(struct.pack(">cBH", b"$", 0, len(rtp)) + rtp)
        time.sleep(0.002)
    conn.close()


def main():
    media = open(sys.argv[2], "rb").read()
    server = socket.create_server(("127.0.0.1", int(sys.argv[1])))
    while True:
        conn, _ = server.accept()
        threading.Thread(target=serve, args=(conn, media), daemon=True).start()


main()
