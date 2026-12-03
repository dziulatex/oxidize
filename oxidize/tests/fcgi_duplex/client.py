"""Prototype FastCGI client keeping STDIN open: sends a call, waits for its
answer, sends the next. Usage: python3 -I client.py HOST PORT SCRIPT"""
import json, socket, struct, sys, time

host, port, script = sys.argv[1], int(sys.argv[2]), sys.argv[3]
BEGIN, END, PARAMS, STDIN, STDOUT, STDERR = 1, 3, 4, 5, 6, 7
BLOCK = 8192  # php-fpm's read_post fills whole 8 KB blocks before returning

def record(kind, content, rid=1):
    return struct.pack(">BBHHBx", 1, kind, rid, len(content), 0) + content

def nv(name, value):
    n, v = name.encode(), value.encode()
    return bytes([len(n)]) + (bytes([len(v)]) if len(v) < 128 else struct.pack(">I", len(v) | 0x80000000)) + n + v

s = socket.create_connection((host, port), timeout=10)
s.sendall(record(BEGIN, struct.pack(">HB5x", 1, 0)))
params = b"".join(nv(k, v) for k, v in {
    "SCRIPT_FILENAME": script, "REQUEST_METHOD": "PUT", "CONTENT_TYPE": "application/x-ndjson",
    "CONTENT_LENGTH": str(BLOCK * 1000), "SERVER_PROTOCOL": "HTTP/1.1", "REQUEST_URI": "/duplex"}.items())
s.sendall(record(PARAMS, params) + record(PARAMS, b""))
buf = b""


def message(obj):
    """One call per 8 KB STDIN chunk: JSON, space padding, a final newline."""
    raw = json.dumps(obj).encode()
    assert len(raw) < BLOCK
    return raw + b" " * (BLOCK - 1 - len(raw)) + b"\n"

def read_line():
    global buf
    while b"\n" not in buf.split(b"\r\n\r\n", 1)[-1] or b"\r\n\r\n" not in buf:
        head = s.recv(8)
        _, kind, _, length, pad = struct.unpack(">BBHHBx", head)
        body = b""
        while len(body) < length + pad:
            body += s.recv(length + pad - len(body))
        if kind == STDOUT:
            buf += body[:length]
        elif kind == END:
            raise EOFError
    head, rest = buf.split(b"\r\n\r\n", 1)
    line, rest = rest.split(b"\n", 1)
    buf = head + b"\r\n\r\n" + rest
    return json.loads(line)

print("ready:", read_line())
for i in range(5):
    t = time.perf_counter()
    s.sendall(record(STDIN, message({"op": f"call{i}"})))
    answer = read_line()
    print(f"call {i}: {answer}  ({(time.perf_counter() - t) * 1e6:.0f} us)")
    time.sleep(0.2)  # the Rust handler doing other work; the PHP request stays open
s.sendall(record(STDIN, message({"op": "end"})) + record(STDIN, b""))
print("last:", read_line())
