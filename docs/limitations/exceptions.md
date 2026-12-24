# Exceptions

Monty implements a fixed set of exception classes.
Sandboxed code [cannot define new exception classes](#custom-subclasses).
See [exception values and uncaught errors](host-values.md#exception-values-and-uncaught-errors) for host behaviour.

## Implemented exception classes

`BaseException`, `Exception`, `SystemExit`, `KeyboardInterrupt`, `GeneratorExit`,
`ArithmeticError`, `OverflowError`, `ZeroDivisionError`, `LookupError`, `BufferError`,
`IndexError`, `KeyError`, `RuntimeError`, `NotImplementedError`,
`RecursionError`, `AttributeError`, `NameError`,
`UnboundLocalError`, `ValueError`, `UnicodeDecodeError`, `UnicodeEncodeError`,
`ImportError`, `ModuleNotFoundError`, `OSError`, `BlockingIOError`, `FileNotFoundError`, `FileExistsError`,
`IsADirectoryError`, `NotADirectoryError`, `PermissionError`,
`AssertionError`, `MemoryError`, `StopIteration`, `SyntaxError`,
`TimeoutError`, `TypeError`.

The following modules also expose exception classes.

- `asyncio.CancelledError` derives directly from `BaseException` and `asyncio.InvalidStateError` from `Exception`.
    Hosts see `asyncio.InvalidStateError` under its defining-module name, `asyncio.exceptions.InvalidStateError`.
- `binascii.Error`, `json.JSONDecodeError`, `statistics.StatisticsError` and `tomllib.TOMLDecodeError` derive from
    `ValueError`.
- `binascii.Incomplete` and `csv.Error` derive directly from `Exception`.
- `dataclasses.FrozenInstanceError` derives from `AttributeError`.
- `io.UnsupportedOperation` derives from both `OSError` and `ValueError`.
    `io.BlockingIOError` is the built-in `BlockingIOError`.
- `re.error` is an alias for `re.PatternError`.

See also the [decimal signals](decimal.md) and [Pydantic errors](pydantic.md).

## Exception classes NOT implemented

`Warning` and all its subclasses (`DeprecationWarning`, etc.),
`EOFError`, `FloatingPointError`,
`ConnectionError` and subclasses (`ConnectionAbortedError`,
`ConnectionRefusedError`, `ConnectionResetError`,
`BrokenPipeError`), `ChildProcessError`,
`InterruptedError`, `ProcessLookupError`, `ReferenceError`,
`StopAsyncIteration`, `SystemError`, `TabError`, `IndentationError`,
`UnicodeError` (parent), `UnicodeTranslateError`,
`EncodingWarning`,
`ExceptionGroup` / `BaseExceptionGroup` (see [language.md](language.md)).

## Constructor and attribute divergences

You can set and read custom exception attributes such as `exc.tag`.
Reading `exc.__dict__` or calling `delattr(exc, 'tag')` raises `AttributeError`.

These constructors store their positional arguments in `exc.args` without validating CPython's signatures.
They do not set the following attributes in the sandbox.

- `OSError` — `errno`, `strerror`, `filename`
- `SyntaxError` — `msg`, `filename`, `lineno`, `offset`, `text`
- `UnicodeDecodeError` and `UnicodeEncodeError` — `encoding`, `object`, `start`, `end`, `reason`
- `JSONDecodeError` and `TOMLDecodeError` — `msg`, `doc`, `pos`, `lineno`, `colno`

When Monty raises `AttributeError`, it leaves `.name` and `.obj` as `None`.
For `ImportError` and `ModuleNotFoundError`, it sets `.name` and leaves `.path` as `None`.

A failed mapping lookup stores the missing key's `str()` text in `KeyError`.
For example, `{}[1]` gives `KeyError('1')` where CPython gives `KeyError(1)`.
Monty calls the key's `__str__` during the lookup, before reporting the error to any handler or host.
If that call raises, Monty substitutes the type name (`KeyError('<K>')`).
Hitting a resource limit inside `__str__` ends the run with `MemoryError` or `TimeoutError`.

`repr(exc)` uses `exc.args`, so a codec error shows a single message where CPython shows all five fields.

`repr(exc)` includes the module name for `json.JSONDecodeError`, `tomllib.TOMLDecodeError`, `re.PatternError`,
`binascii.Error`, `binascii.Incomplete`, `_csv.Error`, `statistics.StatisticsError` and
`asyncio.exceptions.InvalidStateError`.
For example, Monty gives `binascii.Error('bad')` where CPython gives `Error('bad')`.

**Not implemented:** `__traceback__`, `__notes__`, `add_note()`.
A traceback shows only the last exception, even when `__cause__` or `__context__` refers to an earlier exception.
This applies inside the sandbox and on the host.

## Custom subclasses

The only [native base classes](classes.md#inheritance) allowed in the sandbox are `object` and `type`.
`class Foo(Exception): ...` raises `TypeError: Monty does not support subclassing 'Exception': ...`.
Raising a plain user class instance (`raise MyClass()`) fails with
`TypeError: exceptions must derive from BaseException`.

## Control flow in `finally`

`break`/`continue`/`return` inside a `finally` block follows CPython
semantics (the finally body runs exactly once and a `return`/`break`/
`continue` that exits it discards any in-flight exception), but Monty does
not emit CPython 3.14's PEP 765 `SyntaxWarning` for such statements, having
no warnings machinery.

## Attribute errors on type objects

`list.nonexistent` raises `AttributeError: type object 'list' has no attribute 'nonexistent'`, naming the class rather
than the metaclass, and calling it
(`list.nonexistent()`) reports the same message. Both use Monty's name for the
class, which differs from CPython's for one builtin: `pathlib.Path` reports
`PosixPath`, because Monty has a single type where CPython has the `Path`
class and its `PosixPath` instances (see [pathlib.md](pathlib.md)).

## Traceback behaviour

Tracebacks are formatted to match CPython, including the
`File "...", line N, in <function>` lines and `~` caret markers (Monty
uses `~` where CPython uses `^`; the test harness normalizes between
them). Frame names use `<module>` for top-level code.

Known caret divergences:

- CPython suppresses carets on a frame whose location is exactly the call in a
    simple `name = f(...)` assignment or `return f(...)` statement (a noise
    heuristic in `traceback._should_show_carets`); Monty always draws carets for
    the frame's range.
- For a frame whose location spans multiple lines (e.g. a caller frame covering
    a whole multi-line `class` statement), Monty renders the CPython-style source
    block (all lines when the range covers at most three, otherwise
    `...<N lines>...` elision) but never draws caret markers under it, where
    CPython draws multi-line carets for partial-line ranges such as a multi-line
    binary expression.

Monty never emits CPython's `Did you mean: '...'?` suggestions on
`NameError`/`AttributeError`, nor the `Did you mean 'name'?` that CPython adds to an unexpected keyword argument
error. The `NameError`/`AttributeError` divergence is invisible to the test
suite: `scripts/run_traceback.py` strips those suggestions from CPython's output
before comparison, so traceback tests cannot catch it.
