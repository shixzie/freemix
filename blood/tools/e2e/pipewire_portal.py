# A scripted xdg-desktop-portal on the session bus. NOT a real desktop: it plays the documented
# org.freedesktop.portal.ScreenCast conversation over a real dbus-daemon, with real descriptors, and
# gives out a real connection to the PipeWire server. Usage: DIR NODE_ID; DIR/mode says how to behave.
import asyncio, json, os, socket, sys
from dbus_next import Message, MessageType, Variant
from dbus_next.aio import MessageBus

D, NODE = sys.argv[1], int(sys.argv[2])
CAST = 'org.freedesktop.portal.ScreenCast'
tokens = set(); count = 0; sessions = {}

def mode(): return open(D + '/mode').read().strip()
def log(**row):
    with open(D + '/portal.jsonl', 'a') as f: f.write(json.dumps(row) + '\n')

async def main():
    bus = await MessageBus(negotiate_unix_fd=True).connect()
    other = await MessageBus().connect()

    def signal(to, path, interface, member, signature, body, by=None):
        return (by or bus).send(Message(destination=to, path=path, interface=interface, member=member,
                                signature=signature, body=body, message_type=MessageType.SIGNAL))

    def answer(m, options, code, results, delay=0.05):
        path = '/org/freedesktop/portal/desktop/request/%s/%s' % (m.sender[1:].replace('.', '_'), options['handle_token'].value)
        if mode() == 'forged':
            # Another program on the bus claims that the operator agreed to a different node.
            signal(m.sender, path, 'org.freedesktop.portal.Request', 'Response', 'ua{sv}',
                   [0, {'session_handle': Variant('s', '/forged'), 'streams': Variant('a(ua{sv})', [[1, {}]])}], other)
        async def later():
            await asyncio.sleep(delay)
            signal(m.sender, path, 'org.freedesktop.portal.Request', 'Response', 'ua{sv}', [code, results])
        asyncio.ensure_future(later())
        return Message.new_method_return(m, 'o', [path])

    def handler(m):
        global count
        if m.message_type != MessageType.METHOD_CALL or m.interface != CAST: return None
        how = mode()
        if m.member == 'CreateSession':
            o = m.body[0]
            path = '/org/freedesktop/portal/desktop/session/%s/%s' % (m.sender[1:].replace('.', '_'), o['session_handle_token'].value)
            return answer(m, o, 0, {'session_handle': Variant('s', path)})
        if m.member == 'SelectSources':
            path, o = m.body
            old = o['restore_token'].value if 'restore_token' in o else ''
            known = old in tokens; tokens.discard(old)
            sessions[path] = known
            log(call='SelectSources', known=known, old=old, persist=o['persist_mode'].value, cursor=o['cursor_mode'].value, types=o['types'].value)
            return answer(m, o, 0, {})
        if m.member == 'Start':
            path, parent, o = m.body
            log(call='Start', dialog=not sessions[path])
            if how == 'cancel': return answer(m, o, 1, {})
            if how == 'closed':
                signal(m.sender, path, 'org.freedesktop.portal.Session', 'Closed', 'a{sv}', [{}])
                return Message.new_method_return(m, 'o', ['/org/freedesktop/portal/desktop/request/x/y'])
            if how == 'nothing': return answer(m, o, 0, {'streams': Variant('a(ua{sv})', [])})
            count += 1; token = 'permission-%d' % count; tokens.add(token)
            return answer(m, o, 0, {'streams': Variant('a(ua{sv})', [[NODE, {'source_type': Variant('u', 1), 'size': Variant('(ii)', [320, 240])}]]),
                                    'restore_token': Variant('s', token)})
        if m.member == 'OpenPipeWireRemote':
            s = socket.socket(socket.AF_UNIX); s.connect(os.environ['XDG_RUNTIME_DIR'] + '/pipewire-0')
            log(call='OpenPipeWireRemote')
            r = Message.new_method_return(m, 'h', [0], [s.fileno()])
            asyncio.get_event_loop().call_later(1, s.close)
            return r
        return None

    bus.add_message_handler(handler)
    await bus.request_name('org.freedesktop.portal.Desktop')
    print('ready', flush=True)
    await asyncio.get_event_loop().create_future()

asyncio.run(main())
