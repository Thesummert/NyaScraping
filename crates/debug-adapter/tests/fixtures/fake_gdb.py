#!/usr/bin/env python3
"""Deterministic MI peer: no probe, network, ptrace, or installed debugger required."""
import re
import sys
import json
from pathlib import Path

state = "stopped"
frame = 0
breakpoints = False
breakpoint_enabled = True
breakpoint_source = False
values = {}
current_expression = ""
break_on_interrupt = False
live_counter = 0
fail_continue = False
memory_reads = 0
break_on_memory = False
download_pending = False
reset_pending = False
fail_download = False
fail_reset = False
fail_interrupt = False
hold_context = False
loaded_firmware = None
loaded_bytes = None
options_path = Path(sys.argv[0]).with_suffix('.options')
options = json.loads(options_path.read_text()) if options_path.exists() else {}
command_log = Path(sys.argv[0]).with_suffix('.commands') if options else None
fail_reset = options.get('fail_reset', False)

def send(text):
    print(text, flush=True)

def stopped():
    send('*stopped,reason="breakpoint-hit",frame={level="0",func="compute",fullname="/fixture/main.c",line="8"},thread-id="1",stopped-threads="all"')

send('(gdb)')
for line in sys.stdin:
    match = re.match(r'(\d+)(.*)', line.rstrip('\n'))
    if not match:
        continue
    token, command = match.groups()
    if command_log is not None:
        with command_log.open('a') as log:
            log.write(command + '\n')
    if command in ('-test-hold-context', '-test-release-context'):
        hold_context = command == '-test-hold-context'
        send(token + '^done')
        continue
    if hold_context and command.startswith(('-stack-list-frames', '-var-create')):
        send(token + '^error,msg="Context read before the stop was published"')
        continue
    if command == '-test-fail-continue':
        fail_continue = True
        send(token + '^done')
        continue
    if command == '-test-break-on-interrupt':
        break_on_interrupt = True
        send(token + '^done')
        continue
    if command == '-test-break-on-memory':
        break_on_memory = True
        send(token + '^done')
        continue
    if command == '-test-timeout':
        continue
    if command == '-test-log-burst':
        send('~"' + 'x' * 70000 + '"')
        for index in range(5000):
            send('~"diagnostic %d\\n"' % index)
        stopped()
        send(token + '^done')
        continue
    if command == '-test-exit':
        sys.exit(7)
    if command == '-test-fail-download':
        fail_download = True
        send(token + '^done')
        continue
    if command == '-test-fail-reset':
        fail_reset = True
        send(token + '^done')
        continue
    if command == '-test-fail-interrupt':
        fail_interrupt = True
        send(token + '^done')
        continue
    if command.startswith('-file-exec-and-symbols '):
        try:
            loaded_firmware = Path(json.loads(command.split(' ', 1)[1]))
            loaded_bytes = loaded_firmware.read_bytes()
        except (OSError, ValueError):
            send(token + '^error,msg="Cannot load firmware file"')
            continue
        send(token + '^done')
    elif command == '-target-download':
        if loaded_firmware is None or loaded_bytes != loaded_firmware.read_bytes():
            send(token + '^error,msg="Firmware symbols must be reloaded before download"')
            continue
        if state != "stopped":
            send(token + '^error,msg="Cannot download while target is running"')
            continue
        download_pending = True
        if fail_download:
            send(token + '^error,msg="Flash programming failed"')
            continue
        send('+download,{section=".text",section-size="1024",total-size="1024"}')
        send('+download,{section=".text",section-sent="512",section-size="1024",total-sent="512",total-size="1024"}')
        send(token + '^done,address="0x8000000",load-size="1024"')
    elif command.startswith('-target-select'):
        send(token + '^connected')
        if options.get('running', False):
            state = 'running'
            send('*running,thread-id="all"')
        else:
            stopped()
    elif command.startswith('-exec-continue'):
        if download_pending or reset_pending:
            send(token + '^error,msg="Flash context must be reset and register cache flushed before continuing"')
            continue
        if fail_continue:
            send(token + '^error,msg="Continue failed"')
            continue
        live_counter += 1
        state = "running"
        send(token + '^running')
        send('*running,thread-id="all"')
    elif command.startswith(('-exec-interrupt', '-exec-step', '-exec-next', '-exec-finish')):
        if command.startswith('-exec-interrupt') and fail_interrupt:
            send(token + '^error,msg="Target interrupt failed"')
            continue
        state = "stopped"
        send(token + '^done')
        if command.startswith('-exec-interrupt') and not break_on_interrupt:
            send('*stopped,reason="signal-received",signal-name="SIGINT",thread-id="1",stopped-threads="all"')
        else:
            stopped()
    elif command == '-thread-info':
        send(token + '^done,threads=[{id="1",state="' + state + '"}],current-thread-id="1"')
    elif command.startswith('-stack-list-frames'):
        if reset_pending:
            send(token + '^error,msg="Stale register cache after reset"')
            continue
        send(token + '^done,stack=[frame={level="0",func="compute",fullname="/fixture/main.c",line="8",addr="0x8000010"},frame={level="1",func="main",fullname="/fixture/main.c",line="20",addr="0x8000000"}]')
    elif command.startswith('-stack-select-frame'):
        frame = int(command.split()[-1])
        send(token + '^done')
    elif command.startswith('-file-list-exec-source-files '):
        source = json.dumps(r'Z:\Keil Build\Core\main.c')
        send(token + '^done,files=[{file=' + source + ',fullname=' + source + '}]')
    elif command.startswith('-break-insert'):
        if 'missing.c' in command:
            send(token + '^error,msg="No source file named missing.c"')
            continue
        breakpoints = True
        breakpoint_enabled = True
        breakpoint_source = command.startswith('-break-insert --source "/fixture/main.c" --line 8')
        send(token + '^done,bkpt={number="1",enabled="y",original-location="compute"}')
    elif command.startswith('-break-enable'):
        breakpoint_enabled = True
        send(token + '^done')
    elif command.startswith('-break-disable'):
        breakpoint_enabled = False
        send(token + '^done')
    elif command.startswith('-break-delete'):
        breakpoints = False
        send(token + '^done')
    elif command == '-break-list':
        body = ('bkpt={number="1",enabled="' + ('y' if breakpoint_enabled else 'n') + '",original-location="compute"' + (',fullname="/fixture/main.c",line="8"' if breakpoint_source else '') + '}') if breakpoints else ''
        send(token + '^done,BreakpointTable={body=[' + body + ']}')
    elif command.startswith('-var-show-attributes'):
        editable = current_expression not in ('2 + 3', 'readonly')
        send(token + '^done,attr="' + ('editable' if editable else 'noneditable') + '"')
    elif command.startswith('-var-assign'):
        value = command.split(' ', 2)[2].strip('"')
        if value == 'invalid':
            send(token + '^error,msg="Invalid value"')
        else:
            values[current_expression] = value
            send(token + '^done,value="' + value + '"')
    elif command.startswith('-data-read-memory-bytes'):
        _, address, size = command.split()
        address, size = int(address, 0), int(size)
        if address == 0xDEADBEEF:
            send(token + '^error,msg="Memory access failed"')
        else:
            memory_reads += 1
            if break_on_memory:
                state = "stopped"
                stopped()
                break_on_memory = False
            data = bytes((memory_reads + i) & 255 for i in range(size)).hex()
            send(token + '^done,memory=[{begin="' + hex(address) + '",offset="0",end="' + hex(address + size) + '",contents="' + data + '"}]')
    elif command.startswith('-data-evaluate-expression'):
        expression = command.split(' ', 1)[1].strip('"')
        send(token + '^done,value="' + ('0x20000000 <counter>' if expression == '&(counter)' else values.get(expression, '42')) + '"')
    elif command.startswith('-var-create'):
        current_expression = command.split(' ', 3)[3].strip('"')
        if 'missing' in command or 'unavailable.c' in command:
            send(token + '^error,msg="No symbol missing in current context"')
        else:
            send('98765^done,value="unrelated result"')
            send(token + '^done,name="var1",numchild="0",type="int",value="' + values.get(current_expression, str(live_counter) if current_expression == 'live_counter' else ('42' if frame == 0 else '7')) + '"')
    elif command.startswith('-interpreter-exec'):
        if 'monitor reset halt' in command:
            if fail_reset:
                send(token + '^error,msg="Target reset failed"')
                continue
            reset_pending = True
        elif 'maintenance flush register-cache' in command:
            if not reset_pending:
                send(token + '^error,msg="Unexpected register cache flush"')
                continue
            reset_pending = False
            download_pending = False
        state = "stopped"
        send(token + '^done')
        stopped()
    else:
        send(token + '^done')
    send('(gdb)')
