// The license list shown in Settings: the shape of the data file and a few pure helpers.

export type Component = {
  name: string;
  version: string;
  kind: "crate" | "npm" | "android" | "toolchain" | "embedded";
  in?: string;
  source?: string;
  via?: string;
};
export type LicenseText = { text: string; components: Component[] };
export type License = { id: string; name: string; weakCopyleft: boolean; texts: LicenseText[] };
export type Notice = { component: string; file: string; text: string };
export type LicenseData = {
  personal: { name: string; license: string; text: string };
  licenses: License[];
  notices: Notice[];
};

const isObject = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null;
const isString = (value: unknown): value is string => typeof value === "string";
const isArrayOf = (value: unknown, check: (item: unknown) => boolean): boolean => Array.isArray(value) && value.every(check);

const KINDS = ["crate", "npm", "android", "toolchain", "embedded"];
const isOptionalString = (value: unknown): boolean => value === undefined || isString(value);

const isComponent = (value: unknown): boolean =>
  isObject(value) &&
  isString(value.name) &&
  isString(value.version) &&
  isString(value.kind) &&
  KINDS.includes(value.kind) &&
  isOptionalString(value.in) &&
  isOptionalString(value.source) &&
  isOptionalString(value.via);

const isLicenseText = (value: unknown): boolean =>
  isObject(value) && isString(value.text) && isArrayOf(value.components, isComponent);

const isLicense = (value: unknown): boolean =>
  isObject(value) &&
  isString(value.id) &&
  isString(value.name) &&
  typeof value.weakCopyleft === "boolean" &&
  isArrayOf(value.texts, isLicenseText);

const isNotice = (value: unknown): boolean =>
  isObject(value) && isString(value.component) && isString(value.file) && isString(value.text);

/** Checks the shape of the parsed data file. Never throws. */
export function isLicenseData(value: unknown): value is LicenseData {
  if (!isObject(value)) return false;
  const personal = value.personal;
  return (
    isObject(personal) &&
    isString(personal.name) &&
    isString(personal.license) &&
    isString(personal.text) &&
    isArrayOf(value.licenses, isLicense) &&
    isArrayOf(value.notices, isNotice)
  );
}

const keyOf = (c: Component) => JSON.stringify([c.name, c.version, c.kind, c.in ?? null]);

const distinct = (licenses: License[]): number => {
  const seen = new Set<string>();
  for (const license of licenses) for (const text of license.texts) for (const c of text.components) seen.add(keyOf(c));
  return seen.size;
};

/** Distinct components across all licenses (one that appears under several counts once). */
export const countComponents = (data: LicenseData): number => distinct(data.licenses);

/** Distinct components of one license. */
export const licenseCount = (license: License): number => distinct([license]);

/** «name version (in parent)»; the version and the parent are left out when empty. */
export const componentLabel = (c: Component): string => `${c.name}${c.version ? ` ${c.version}` : ""}${c.in ? ` (in ${c.in})` : ""}`;
