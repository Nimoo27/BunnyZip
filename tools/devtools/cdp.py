import socket, base64, os, json, struct, urllib.request, sys

def connect(match=None):
    t = json.load(urllib.request.urlopen('http://127.0.0.1:9222/json', timeout=5))
    pages = [x for x in t if x.get('type') == 'page']
    if match == 'main':
        pages = [x for x in pages if x.get('url', '').rstrip('/') == 'http://tauri.localhost'] or pages
    elif match == 'progress':
        pages = [x for x in pages if 'progress.html' in x.get('url', '')] or pages
    elif match:
        pages = [x for x in pages if match in x.get('url', '')] or pages
    url = (pages or t)[0]['webSocketDebuggerUrl']
    rest = url[5:]; hostport, path = rest.split('/', 1); host, port = hostport.split(':')
    s = socket.create_connection((host, int(port)), timeout=90)
    key = base64.b64encode(os.urandom(16)).decode()
    s.sendall(f"GET /{path} HTTP/1.1\r\nHost: {hostport}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nOrigin: http://localhost\r\n\r\n".encode())
    buf = b''
    while b'\r\n\r\n' not in buf: buf += s.recv(4096)
    return s

def send(s, obj):
    data = json.dumps(obj).encode(); mask = os.urandom(4)
    hdr = bytearray([0x81]); n = len(data)
    if n < 126: hdr.append(0x80 | n)
    elif n < 65536: hdr.append(0x80 | 126); hdr += struct.pack('>H', n)
    else: hdr.append(0x80 | 127); hdr += struct.pack('>Q', n)
    hdr += mask
    s.sendall(bytes(hdr) + bytes(b ^ mask[i%4] for i,b in enumerate(data)))

def recvn(s, n):
    b = b''
    while len(b) < n:
        c = s.recv(n - len(b))
        if not c: raise EOFError
        b += c
    return b

def recv(s):
    while True:
        h = recvn(s, 2); op = h[0] & 0x0f; n = h[1] & 0x7f
        if n == 126: n = struct.unpack('>H', recvn(s, 2))[0]
        elif n == 127: n = struct.unpack('>Q', recvn(s, 8))[0]
        data = recvn(s, n)
        if op == 1: return json.loads(data.decode())
        if op == 9:  # ping -> pong
            continue
        if op == 8: raise EOFError

def call(s, method, params=None, mid=1):
    send(s, {'id': mid, 'method': method, 'params': params or {}})
    while True:
        m = recv(s)
        if m.get('id') == mid: return m

if __name__ == '__main__':
    s = connect()
    method = sys.argv[1]
    params = json.loads(sys.argv[2]) if len(sys.argv) > 2 else {}
    try:
        r = call(s, method, params)
        print(json.dumps(r, ensure_ascii=False)[:3000])
    except Exception as e:
        print('ERR', type(e).__name__, e)
