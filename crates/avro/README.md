# xmlcraft-avro

Apache Avro object container files (specification 1.11) as text, and back.

- **Reading** (`read`): the text is JSON Lines. The first line is the file's metadata, the schema as JSON among it (`{"avro.schema": …, "avro.codec": "deflate"}`); each further line is one record in the Avro JSON encoding (a union value that is not null is `{"type": value}`; `bytes` and `fixed` are strings whose characters U+0000–U+00FF are the bytes; logical types are shown as the type beneath them). A float that is not a number is `"NaN"`, `"Infinity"` or `"-Infinity"`.
- **Writing** (`write`): a text that was not changed is written as the bytes it was read from. When the first line is unchanged, each block whose records are unchanged keeps its bytes; the others are encoded. A record that does not fit the schema is refused with its line.
- **Codecs**: `null` and `deflate`, the two the specification requires. `snappy`, `bzip2`, `xz` and `zstandard` are refused.
- **Bounds**: untrusted input. Nesting, the number of values, the size of a decompressed block and of the text are capped.
