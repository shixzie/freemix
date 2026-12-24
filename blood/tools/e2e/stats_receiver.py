"""HTTPS receiver for alerts: checks the signature as a receiver would, refuses the first attempt, logs one JSON line each."""
import hashlib, hmac, http.server, json, os, ssl, sys, time

port, cert, key, log = int(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4]
secret = os.environ["FM_HOOK_SECRET"].encode()
seen = 0


class Receiver(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        global seen
        body = self.rfile.read(int(self.headers["Content-Length"]))
        stamp = self.headers["X-FreeMix-Timestamp"]
        want = "sha256=" + hmac.new(secret, stamp.encode() + b"." + body, hashlib.sha256).hexdigest()
        seen += 1
        status = 503 if seen == 1 else 204
        with open(log, "a") as out:
            out.write(json.dumps({"signed": hmac.compare_digest(want, self.headers["X-FreeMix-Signature"]), "fresh": abs(time.time() - int(stamp)) < 30,
                "id": self.headers["X-FreeMix-Delivery"], "status": status, "body": json.loads(body)}) + "\n")
        self.send_response(status)
        if status != 204:  # HTTP forbids naming a length here
            self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, *args):
        pass


server = http.server.HTTPServer(("127.0.0.1", port), Receiver)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(cert, key)
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
