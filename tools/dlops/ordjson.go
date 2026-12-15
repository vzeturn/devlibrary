package main

// Order-preserving JSON: the op registry files are written with their key order, which a Go map
// would sort. Encoding follows JSON.stringify(value, null, indent) so regenerated files stay byte
// identical to the old Node scripts.

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"strconv"
	"strings"
)

type jobj struct {
	keys []string
	m    map[string]any
}

func newObj() *jobj { return &jobj{m: map[string]any{}} }

func (o *jobj) set(k string, v any) *jobj {
	if _, ok := o.m[k]; !ok {
		o.keys = append(o.keys, k)
	}
	o.m[k] = v
	return o
}

func (o *jobj) get(k string) any { return o.m[k] }

func (o *jobj) has(k string) bool { _, ok := o.m[k]; return ok }

func (o *jobj) copy() *jobj {
	c := newObj()
	for _, k := range o.keys {
		c.set(k, o.m[k])
	}
	return c
}

func parseOrdered(data []byte) (any, error) {
	d := json.NewDecoder(bytes.NewReader(data))
	d.UseNumber()
	v, err := readValue(d)
	if err != nil {
		return nil, err
	}
	if _, err := d.Token(); err != io.EOF {
		return nil, fmt.Errorf("trailing data after JSON value")
	}
	return v, nil
}

func readValue(d *json.Decoder) (any, error) {
	t, err := d.Token()
	if err != nil {
		return nil, err
	}
	if del, ok := t.(json.Delim); ok {
		switch del {
		case '{':
			o := newObj()
			for d.More() {
				kt, err := d.Token()
				if err != nil {
					return nil, err
				}
				v, err := readValue(d)
				if err != nil {
					return nil, err
				}
				o.set(kt.(string), v)
			}
			_, err := d.Token()
			return o, err
		case '[':
			a := []any{}
			for d.More() {
				v, err := readValue(d)
				if err != nil {
					return nil, err
				}
				a = append(a, v)
			}
			_, err := d.Token()
			return a, err
		}
	}
	return t, nil
}

func jsString(s string) string {
	var b strings.Builder
	b.WriteByte('"')
	for _, r := range s {
		switch {
		case r == '"':
			b.WriteString("\\\"")
		case r == '\\':
			b.WriteString("\\\\")
		case r == '\b':
			b.WriteString("\\b")
		case r == '\f':
			b.WriteString("\\f")
		case r == '\n':
			b.WriteString("\\n")
		case r == '\r':
			b.WriteString("\\r")
		case r == '\t':
			b.WriteString("\\t")
		case r < 0x20:
			fmt.Fprintf(&b, "\\u%04x", r)
		default:
			b.WriteRune(r)
		}
	}
	b.WriteByte('"')
	return b.String()
}

// stringify mirrors JSON.stringify(v, null, indent); indent 0 is compact.
func stringify(v any, indent int) string {
	var b strings.Builder
	writeJS(&b, v, indent, 0)
	return b.String()
}

func writeJS(b *strings.Builder, v any, indent, depth int) {
	nl := func(d int) {
		if indent > 0 {
			b.WriteByte('\n')
			b.WriteString(strings.Repeat(" ", indent*d))
		}
	}
	switch x := v.(type) {
	case nil:
		b.WriteString("null")
	case bool:
		b.WriteString(strconv.FormatBool(x))
	case json.Number:
		b.WriteString(x.String())
	case int:
		b.WriteString(strconv.Itoa(x))
	case string:
		b.WriteString(jsString(x))
	case []string:
		a := make([]any, len(x))
		for i := range x {
			a[i] = x[i]
		}
		writeJS(b, a, indent, depth)
	case []any:
		if len(x) == 0 {
			b.WriteString("[]")
			return
		}
		b.WriteByte('[')
		for i, e := range x {
			if i > 0 {
				b.WriteByte(',')
			}
			nl(depth + 1)
			writeJS(b, e, indent, depth+1)
		}
		nl(depth)
		b.WriteByte(']')
	case *jobj:
		if len(x.keys) == 0 {
			b.WriteString("{}")
			return
		}
		b.WriteByte('{')
		for i, k := range x.keys {
			if i > 0 {
				b.WriteByte(',')
			}
			nl(depth + 1)
			b.WriteString(jsString(k))
			b.WriteByte(':')
			if indent > 0 {
				b.WriteByte(' ')
			}
			writeJS(b, x.m[k], indent, depth+1)
		}
		nl(depth)
		b.WriteByte('}')
	default:
		panic(fmt.Sprintf("stringify: unsupported %T", v))
	}
}
