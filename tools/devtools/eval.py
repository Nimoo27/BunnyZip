import sys, os, json, base64
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import cdp

def main():
    s = cdp.connect(sys.argv[2] if len(sys.argv) > 2 and sys.argv[1] != '--shot' else None)
    if sys.argv[1] == '--shot':
        r = cdp.call(s, 'Page.captureScreenshot', {'format': 'png'})
        data = base64.b64decode(r['result']['data'])
        open(sys.argv[2], 'wb').write(data)
        print('saved', sys.argv[2], len(data))
        return
    js = open(sys.argv[1], encoding='utf-8').read()
    r = cdp.call(s, 'Runtime.evaluate', {'expression': js, 'returnByValue': True, 'awaitPromise': True})
    res = r.get('result', {})
    if 'exceptionDetails' in res:
        print('EXC', json.dumps(res['exceptionDetails'], ensure_ascii=False)[:1500])
        return
    v = res.get('result', {}).get('value')
    print(v if isinstance(v, str) else json.dumps(v, ensure_ascii=False)[:3000])

main()
