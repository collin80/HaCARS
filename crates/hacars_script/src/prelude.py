# What a player's program finds in the interpreter. It runs once before every program, with the
# functions of lib.rs in reach: _write, _recv, _send, _filter, _sleep, _now, _seed and _math.
import sys

_Module = type(sys)


def _module(name, source, natives):
    module = _Module(name)
    module.__dict__.update(natives)
    exec(compile(source, f"<{name}>", "exec"), module.__dict__)
    sys.modules[name] = module
    return module


class _Console:
    encoding = "utf-8"

    def write(self, text):
        _write(str(text))
        return len(text)

    def flush(self):
        pass

    def isatty(self):
        return False


sys.stdout = sys.stderr = _Console()

_module("time", '''
def sleep(secs):
    if secs < 0:
        raise ValueError("sleep length must be non-negative")
    _sleep(float(secs))

def time():
    return _now()

monotonic = perf_counter = time

def time_ns():
    return int(_now() * 1e9)

monotonic_ns = perf_counter_ns = time_ns
''', {"_now": _now, "_sleep": _sleep})

_module("math", '''
pi, e, tau, inf, nan = _math("pi", 0.0), _math("e", 0.0), 2 * _math("pi", 0.0), float("inf"), float("nan")

def _one(name):
    def function(x):
        return _math(name, float(x))
    function.__name__ = name
    return function

sqrt, exp, log2, log10 = _one("sqrt"), _one("exp"), _one("log2"), _one("log10")
sin, cos, tan, asin, acos, atan = _one("sin"), _one("cos"), _one("tan"), _one("asin"), _one("acos"), _one("atan")

def log(x, base=None):
    return _math("ln", float(x)) if base is None else _math("ln", float(x)) / _math("ln", float(base))

def floor(x):
    return int(x // 1)

def ceil(x):
    return -int(-x // 1)

def trunc(x):
    return int(x)

def fabs(x):
    return abs(float(x))

def pow(x, y):
    return float(x) ** float(y)

def radians(x):
    return x * pi / 180

def degrees(x):
    return x * 180 / pi

def isnan(x):
    return x != x

def isclose(a, b, *, rel_tol=1e-09, abs_tol=0.0):
    return a == b or abs(a - b) <= max(rel_tol * max(abs(a), abs(b)), abs_tol)

def gcd(*numbers):
    a = 0
    for b in numbers:
        while b:
            a, b = b, a % b
    return abs(a)

def prod(numbers, *, start=1):
    for n in numbers:
        start *= n
    return start
''', {"_math": _math})

_module("random", '''
_state = 0

def seed(value):
    global _state
    _state = hash(value) & 0xFFFFFFFFFFFFFFFF

def getrandbits(n):
    global _state
    result = 0
    for _ in range((n + 31) // 32):
        _state = (_state + 0x9E3779B97F4A7C15) & 0xFFFFFFFFFFFFFFFF
        z = ((_state ^ _state >> 30) * 0xBF58476D1CE4E5B9) & 0xFFFFFFFFFFFFFFFF
        z = ((z ^ z >> 27) * 0x94D049BB133111EB) & 0xFFFFFFFFFFFFFFFF
        result = result << 32 | (z ^ z >> 31) >> 32
    return result & (1 << n) - 1

def random():
    return getrandbits(53) / (1 << 53)

def uniform(a, b):
    return a + (b - a) * random()

def randrange(start, stop=None, step=1):
    numbers = range(start) if stop is None else range(start, stop, step)
    if not numbers:
        raise ValueError("empty range for randrange()")
    return numbers[int(random() * len(numbers))]

def randint(a, b):
    return randrange(a, b + 1)

def randbytes(n):
    return bytes(getrandbits(8) for _ in range(n))

def choice(items):
    if not items:
        raise IndexError("Cannot choose from an empty sequence")
    return items[randrange(len(items))]

def shuffle(items):
    for i in range(len(items) - 1, 0, -1):
        j = randrange(i + 1)
        items[i], items[j] = items[j], items[i]

def sample(items, k):
    items = list(items)
    shuffle(items)
    return items[:k]
''', {}).seed(_seed)

_module("struct", '''
class error(Exception):
    pass

_SIZES = {"b": 1, "B": 1, "h": 2, "H": 2, "i": 4, "I": 4, "l": 4, "L": 4, "q": 8, "Q": 8, "x": 1, "?": 1}

def _parse(format):
    order, codes, count = "little", [], ""
    if format[:1] in ("<", ">", "!", "=", "@"):
        order = "big" if format[0] in ">!" else "little"
        format = format[1:]
    for c in format:
        if c.isdigit():
            count += c
        elif c in _SIZES:
            codes += [c] * int(count or 1)
            count = ""
        elif not c.isspace():
            raise error(f"bad char in struct format, or not available here: {c!r}")
    return order, codes

def calcsize(format):
    return sum(_SIZES[c] for c in _parse(format)[1])

def pack(format, *values):
    order, codes = _parse(format)
    wanted = sum(c != "x" for c in codes)
    if len(values) != wanted:
        raise error(f"pack expected {wanted} items for packing (got {len(values)})")
    values, data = iter(values), b""
    for c in codes:
        try:
            data += b"\\\\0" if c == "x" else int(next(values)).to_bytes(_SIZES[c], order, signed=c.islower())
        except OverflowError:
            raise error(f"argument out of range for {c!r}") from None
    return data

def unpack_from(format, data, offset=0):
    order, codes = _parse(format)
    values = []
    for c in codes:
        part = bytes(data[offset:offset + _SIZES[c]])
        if len(part) < _SIZES[c]:
            raise error("not enough data to unpack")
        offset += _SIZES[c]
        if c != "x":
            value = int.from_bytes(part, order, signed=c.islower())
            values.append(bool(value) if c == "?" else value)
    return tuple(values)

def unpack(format, data):
    if len(data) != calcsize(format):
        raise error(f"unpack requires a buffer of {calcsize(format)} bytes")
    return unpack_from(format, data)
''', {})

_module("collections", '''
from _collections import deque, defaultdict

class OrderedDict(dict):
    pass

class Counter(dict):
    def __init__(self, items=()):
        super().__init__()
        self.update(items)

    def __missing__(self, key):
        return 0

    def update(self, items=()):
        if isinstance(items, dict):
            for key, n in items.items():
                self[key] += n
        else:
            for item in items:
                self[item] += 1

    def most_common(self, n=None):
        return sorted(self.items(), key=lambda item: -item[1])[:n]

    def total(self):
        return sum(self.values())
''', {})

_module("functools", '''
from _functools import partial, reduce

def cache(function):
    known = {}
    def remembering(*args):
        if args not in known:
            known[args] = function(*args)
        return known[args]
    return remembering

def lru_cache(maxsize=128):
    return cache(maxsize) if callable(maxsize) else cache
''', {})

_module("can", '''
class CanError(Exception):
    """Base class of the errors in this module."""

class CanOperationError(CanError):
    pass

class Message:
    def __init__(self, timestamp=0.0, arbitration_id=0, is_extended_id=True, is_remote_frame=False,
                 is_error_frame=False, channel=None, dlc=None, data=None, is_fd=False, is_rx=True,
                 bitrate_switch=False, error_state_indicator=False, check=False):
        self.timestamp = timestamp
        self.arbitration_id = arbitration_id
        self.is_extended_id = is_extended_id
        self.is_remote_frame = is_remote_frame
        self.is_error_frame = is_error_frame
        self.channel = channel
        self.data = bytearray(data) if data is not None else bytearray()
        self.dlc = len(self.data) if dlc is None else dlc
        self.is_fd = is_fd
        self.is_rx = is_rx
        self.bitrate_switch = bitrate_switch
        self.error_state_indicator = error_state_indicator

    def __len__(self):
        return self.dlc

    def __str__(self):
        name = f"{self.arbitration_id:08x}" if self.is_extended_id else f"{self.arbitration_id:03x}"
        kind = " F" if self.is_fd else ""
        data = " ".join(f"{b:02x}" for b in self.data)
        return f"Timestamp: {self.timestamp:12.6f}    ID: {name:>8}{kind}    DL: {self.dlc:2}    {data}"

    def __repr__(self):
        return (f"can.Message(timestamp={self.timestamp}, arbitration_id={self.arbitration_id:#x}, "
                f"is_extended_id={self.is_extended_id}, dlc={self.dlc}, "
                f"data=[{', '.join(f'{b:#x}' for b in self.data)}])")

class BusABC:
    pass

class Bus(BusABC):
    """The bus that was in view when the program was started, whatever else it's told."""

    def __init__(self, channel=None, interface=None, bustype=None, can_filters=None, **others):
        self.channel_info = "the car's bus"
        self.set_filters(can_filters)

    def recv(self, timeout=None):
        got = _recv(None if timeout is None else float(timeout))
        if got is None:
            return None
        at, frame_id, extended, fd, brs, data = got
        return Message(timestamp=at, arbitration_id=frame_id, is_extended_id=extended, is_fd=fd,
                       bitrate_switch=brs, data=data)

    def send(self, msg, timeout=None):
        if msg.is_remote_frame or msg.is_error_frame:
            raise CanOperationError("only data frames can be sent here")
        problem = _send(int(msg.arbitration_id), bool(msg.is_extended_id), bool(msg.is_fd),
                        bool(msg.bitrate_switch), bytes(msg.data))
        if problem:
            raise CanOperationError(problem)

    def set_filters(self, filters=None):
        _filter([int(f[key]) for f in filters or [] for key in ("can_id", "can_mask")])

    def flush_tx_buffer(self):
        pass

    def shutdown(self):
        pass

    def __iter__(self):
        while True:
            yield self.recv()

    def __enter__(self):
        return self

    def __exit__(self, *error):
        self.shutdown()

ThreadSafeBus = Bus
''', {"_recv": _recv, "_send": _send, "_filter": _filter})


def _input(prompt=""):
    raise RuntimeError("there's no input() here: write the value into the program")


import builtins

builtins.input = _input
# A second thread would go on when the program has ended.
for _name in ("_thread", "_interpreters", "_testinternalcapi"):
    sys.modules[_name] = None
