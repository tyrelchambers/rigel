export function specFromManifest(yaml: string): string[] {
  const lines = yaml.split("\n");
  const start = lines.indexOf("spec:");
  if (start < 0) return [];
  const rest = lines.slice(start + 1);
  const end = rest.findIndex((line) => line !== "" && !line.startsWith(" "));
  const body = end < 0 ? rest : rest.slice(0, end);
  while (body[body.length - 1] === "") body.pop();
  return body.map((line) => line.replace(/^ {2}/, ""));
}
