import type { z } from "zod";

// Wire readers must ignore keys a newer peer adds. Contract tests run this over every schema that
// parses data from another process and expect an empty list. Local files that should reject typos
// are not wire schemas and are not audited.

type SchemaDef = z.core.$ZodTypeDef & Record<string, unknown>;

function defOf(schema: unknown): SchemaDef {
  return (schema as z.core.$ZodType)._zod.def as SchemaDef;
}

// Names a union branch by its literal tag so a failing audit points at a message, not an index.
function optionTag(option: unknown, discriminator: unknown): string | undefined {
  const def = defOf(option);
  if (def.type !== "object") return undefined;
  const key = typeof discriminator === "string" ? discriminator : "type";
  const tag = (def.shape as Record<string, unknown>)[key];
  if (!tag) return undefined;
  const tagDef = defOf(tag);
  return tagDef.type === "literal" ? (tagDef.values as unknown[]).join(",") : undefined;
}

// Wrappers whose one child is `def.innerType`.
const WRAPPER_TYPES = new Set([
  "optional",
  "nullable",
  "default",
  "prefault",
  "nonoptional",
  "readonly",
  "catch",
  "success",
  "promise",
]);

function childrenOf(def: SchemaDef): Array<[string, unknown]> {
  if (WRAPPER_TYPES.has(def.type)) return [["", def.innerType]];
  switch (def.type) {
    case "object":
      return Object.entries(def.shape as Record<string, unknown>).map(([key, child]) => [
        `.${key}`,
        child,
      ]);
    case "array":
    case "set":
      return [["[]", def.element ?? def.valueType]];
    case "union":
      return (def.options as unknown[]).map((option, index) => [
        `|${optionTag(option, def.discriminator) ?? index}`,
        option,
      ]);
    case "intersection":
      return [
        ["&left", def.left],
        ["&right", def.right],
      ];
    case "tuple":
      return [
        ...(def.items as unknown[]).map((item, index): [string, unknown] => [`[${index}]`, item]),
        ...(def.rest ? [["[...]", def.rest] as [string, unknown]] : []),
      ];
    case "record":
    case "map":
      return [
        ["{key}", def.keyType],
        ["{value}", def.valueType],
      ];
    case "pipe":
      return [
        ["<in>", def.in],
        ["<out>", def.out],
      ];
    case "lazy":
      return [["", (def.getter as () => unknown)()]];
    default:
      return [];
  }
}

function findSchemaPaths(schema: z.ZodType, matches: (def: SchemaDef) => boolean): string[] {
  const paths: string[] = [];
  const visited = new Set<unknown>();
  const visit = (node: unknown, path: string): void => {
    if (visited.has(node)) return;
    visited.add(node);
    const def = defOf(node);
    if (matches(def)) paths.push(path || "<root>");
    for (const [segment, child] of childrenOf(def)) {
      visit(child, `${path}${segment}`);
    }
  };
  visit(schema, "");
  return paths;
}

/** Paths of objects that reject additive wire fields. */
export function findStrictObjectPaths(schema: z.ZodType): string[] {
  return findSchemaPaths(schema, (def) =>
    def.type === "object" && !!def.catchall && defOf(def.catchall).type === "never",
  );
}

/** zod-aot silently omits branches that use an enum instead of a literal tag. */
export function findEnumDiscriminatorPaths(schema: z.ZodType): string[] {
  return findSchemaPaths(schema, (def) => {
    const key = def.discriminator;
    if (def.type !== "union" || typeof key !== "string") return false;
    return (def.options as unknown[]).some((option) => {
      const branch = defOf(option);
      if (branch.type !== "object") return false;
      const tag = (branch.shape as Record<string, unknown>)[key];
      return !!tag && defOf(tag).type === "enum";
    });
  });
}
