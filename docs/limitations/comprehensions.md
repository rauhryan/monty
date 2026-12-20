# Comprehensions and generator expressions

For generator-specific restrictions, see [generators.md](generators.md).

## Divergences from CPython

- **Unpacking in a comprehension's result expression is unsupported.** Forms such as `[*xs for xs in groups]` and `{**d for d in mappings}` raise `NotImplementedError` before execution.
    Unpacking in the `for` target is unaffected.
- **List, set and dict comprehensions reject attribute and subscript targets.**
    CPython accepts
    `[i for obj.x in xs]` and `[i for d[k] in xs]`; Monty raises
    `SyntaxError: comprehension target must be a name, not an attribute` (or
    `not a subscript`).
    Generator expressions accept both targets.
- **`locals()` omits active loop targets** in list, set and dict comprehensions.
    CPython includes them in the body.
    In a generator expression, both Monty and CPython include the active targets.
- **Generator expression nesting.** Each `for` and `if` clause counts toward the parser nesting limit.
- **Maximum number of `for` clauses.** Monty caps each list, set or dict comprehension at
    255 `for` clauses.
    Exceeding this raises
    `SyntaxError: comprehension has too many nested clauses (N); maximum is 255`.
    These comprehensions can hit a tighter
    `SyntaxError: comprehension target + iterator count exceeds u8 depth operand` before that point.
    CPython has no equivalent compile-time limit.
