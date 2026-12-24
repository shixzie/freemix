#!/usr/bin/python3
"""A scripted RealtimeKit on a private system bus: rtkit_priority.py grant|high|refuse|late|never
Prints one JSON row per call. A grant is real: this process has the right to it and changes the caller's thread."""
import asyncio, json, os, sys
from dbus_next import BusType, DBusError, PropertyAccess
from dbus_next.aio import MessageBus
from dbus_next.service import ServiceInterface, dbus_property, method

mode = sys.argv[1]
def tell(**row): print(json.dumps(row), flush=True)

class Kit(ServiceInterface):
    def __init__(self): super().__init__('org.freedesktop.RealtimeKit1')
    @dbus_property(access=PropertyAccess.READ)
    def MaxRealtimePriority(self) -> 'i': return 15
    @dbus_property(access=PropertyAccess.READ)
    def RTTimeUSecMax(self) -> 'x': return 150000
    @dbus_property(access=PropertyAccess.READ)
    def MinNiceLevel(self) -> 'i': return -9
    @method()
    async def MakeThreadRealtime(self, thread: 't', priority: 'u'):
        limit = [r.split()[3:5] for r in open('/proc/%d/limits' % thread) if r.startswith('Max realtime timeout')][0]
        tell(call='realtime', priority=priority, limit=limit)
        if mode == 'never': await asyncio.sleep(3600)
        if mode == 'late': await asyncio.sleep(2)
        if mode in ('high', 'refuse'): raise DBusError('org.freedesktop.DBus.Error.AccessDenied', 'no')
        # As the real one: no thread that may run for longer than it allows.
        if priority > 15 or limit[1] == 'unlimited' or int(limit[1]) > 150000: raise DBusError('org.freedesktop.DBus.Error.AccessDenied', 'limits')
        os.sched_setscheduler(thread, os.SCHED_RR | os.SCHED_RESET_ON_FORK, os.sched_param(priority))
    @method()
    async def MakeThreadHighPriority(self, thread: 't', priority: 'i'):
        tell(call='high', priority=priority)
        if mode != 'high': raise DBusError('org.freedesktop.DBus.Error.AccessDenied', 'no')
        os.setpriority(os.PRIO_PROCESS, thread, priority)

async def main():
    bus = await MessageBus(bus_type=BusType.SYSTEM).connect()
    bus.export('/org/freedesktop/RealtimeKit1', Kit())
    await bus.request_name('org.freedesktop.RealtimeKit1')
    tell(ready=True)
    await bus.wait_for_disconnect()
asyncio.run(main())
