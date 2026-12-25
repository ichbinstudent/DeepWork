/**
 * What to do about a missing connection, from the error of the browser or of
 * DeepWork's native messaging host.
 */
export function describeProblem(lastError) {
  const error = String(lastError ?? "").toLowerCase();
  // Chrome: "Specified native messaging host not found." Firefox: "No such
  // native application io.github.ichbinstudent.deepwork".
  if (error.includes("host not found") || error.includes("no such native application")) {
    return "This browser can't find DeepWork. Install or update the DeepWork app. Browsers installed as a Flatpak or Snap may not be able to connect.";
  }
  if (error.includes("forbidden")) {
    return "DeepWork doesn't know this copy of the extension. Add the one from DeepWork's folder: in the app, open Settings and choose Set Up next to Browser extension.";
  }
  return "DeepWork's service isn't answering. Restart the computer, or open the DeepWork app to see what's wrong.";
}
