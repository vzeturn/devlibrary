// Package config is layered configuration: defaults, then a JSON file, then env.
// It follows the rules of the Rust crate dl-config.
package config

import (
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"sort"
	"strconv"
	"strings"
)

// Config is a flat dotted-key map. Later layers override earlier ones.
type Config struct{ v map[string]string }

// New returns an empty Config.
func New() *Config { return &Config{v: map[string]string{}} }

// SetDefault sets key only when no layer set it yet.
func (c *Config) SetDefault(key, val string) {
	if _, ok := c.v[key]; !ok {
		c.v[key] = val
	}
}

// Set sets key, replacing any earlier layer.
func (c *Config) Set(key, val string) { c.v[key] = val }

// LoadJSON merges a JSON object; nested objects flatten with ".", arrays keep their JSON text, nulls are skipped.
func (c *Config) LoadJSON(raw []byte) error {
	dec := json.NewDecoder(strings.NewReader(string(raw)))
	dec.UseNumber()
	var top map[string]any
	if err := dec.Decode(&top); err != nil {
		return fmt.Errorf("config: not a JSON object: %w", err)
	}
	c.flatten("", top)
	return nil
}

func (c *Config) flatten(prefix string, m map[string]any) {
	for k, x := range m {
		key := k
		if prefix != "" {
			key = prefix + "." + k
		}
		switch t := x.(type) {
		case nil:
		case map[string]any:
			c.flatten(key, t)
		case string:
			c.v[key] = t
		case json.Number:
			c.v[key] = t.String()
		case bool:
			c.v[key] = strconv.FormatBool(t)
		default:
			b, _ := json.Marshal(t)
			c.v[key] = string(b)
		}
	}
}

// LoadFile merges a JSON file.
func (c *Config) LoadFile(path string) error {
	raw, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	if err := c.LoadJSON(raw); err != nil {
		return fmt.Errorf("%s: %w", path, err)
	}
	return nil
}

// LoadFileOptional is LoadFile, but a missing file is not an error; it reports whether the file was found.
func (c *Config) LoadFileOptional(path string) (bool, error) {
	err := c.LoadFile(path)
	if errors.Is(err, fs.ErrNotExist) {
		return false, nil
	}
	return err == nil, err
}

// LoadEnv merges the process environment: PREFIX_A__B_C sets a.b_c.
func (c *Config) LoadEnv(prefix string) { c.LoadEnvFrom(prefix, os.Environ()) }

// LoadEnvFrom is LoadEnv over explicit "NAME=value" entries.
func (c *Config) LoadEnvFrom(prefix string, environ []string) {
	for _, e := range environ {
		name, val, ok := strings.Cut(e, "=")
		if !ok || !strings.HasPrefix(name, prefix) || len(name) == len(prefix) {
			continue
		}
		c.v[strings.ReplaceAll(strings.ToLower(name[len(prefix):]), "__", ".")] = val
	}
}

// Get returns the value of key.
func (c *Config) Get(key string) (string, bool) { v, ok := c.v[key]; return v, ok }

// GetOr returns the value of key or def.
func (c *Config) GetOr(key, def string) string {
	if v, ok := c.v[key]; ok {
		return v
	}
	return def
}

// Require returns the value of key, which must be present and non-empty.
func (c *Config) Require(key string) (string, error) {
	if v := c.v[key]; v != "" {
		return v, nil
	}
	return "", fmt.Errorf("missing config key %s", key)
}

// Uint returns key as an unsigned integer; ok is false when absent.
func (c *Config) Uint(key string) (n uint64, ok bool, err error) {
	v, found := c.v[key]
	if !found {
		return 0, false, nil
	}
	n, err = strconv.ParseUint(strings.TrimSpace(v), 10, 64)
	if err != nil {
		return 0, false, fmt.Errorf("config key %s: expected unsigned integer", key)
	}
	return n, true, nil
}

// Keys lists the keys (values may be secrets; never print them).
func (c *Config) Keys() []string {
	ks := make([]string, 0, len(c.v))
	for k := range c.v {
		ks = append(ks, k)
	}
	sort.Strings(ks)
	return ks
}

// String lists keys only.
func (c *Config) String() string { return "config" + fmt.Sprint(c.Keys()) }
