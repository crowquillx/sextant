// For the tests.

/** The parts of a Durable Object's storage used here. Like the real one it keeps copies. */
export class Storage {
  kept = new Map();
  async get(key) {
    return structuredClone(this.kept.get(key));
  }
  async put(key, value) {
    for (const [k, v] of typeof key === 'string' ? [[key, value]] : Object.entries(key)) this.kept.set(k, structuredClone(v));
  }
  async delete(keys) {
    for (const k of [keys].flat()) this.kept.delete(k);
  }
  async list({ prefix }) {
    return new Map([...this.kept].filter(([k]) => k.startsWith(prefix)).sort());
  }
}
