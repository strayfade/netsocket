/**
 * Registered local slash commands for the desktop command palette.
 * Entries that start with `/` are matched here and never sent to netsocket.
 */

export function createSlashCommands({ openSettings, openOtp, openHistory, clearPanels, cancelQuery }) {
  return [
    {
      name: "/settings",
      aliases: ["/config", "/prefs"],
      description: "Open overlay settings",
      run: () => {
        openSettings();
        return { handled: true };
      },
    },
    {
      name: "/otp",
      aliases: ["/auth", "/codes"],
      description: "Show authenticator OTP codes",
      run: () => {
        openOtp();
        return { handled: true };
      },
    },
    {
      name: "/history",
      aliases: ["/alerts"],
      description: "Show recent received alerts",
      run: () => {
        openHistory();
        return { handled: true };
      },
    },
    {
      name: "/clear",
      aliases: ["/cls", "/reset"],
      description: "Close all response panels and reset the command position",
      run: () => {
        clearPanels();
        return { handled: true };
      },
    },
    {
      name: "/cancel",
      aliases: ["/stop"],
      description: "Stop the running query",
      run: () => {
        cancelQuery();
        return { handled: true };
      },
    },
  ];
}

function commandNames(command) {
  const names = [command.name];
  if (Array.isArray(command.aliases)) {
    for (const alias of command.aliases) names.push(alias);
  }
  return names.map((name) => String(name).toLowerCase());
}

export function matchSlashCommand(text, commands) {
  const trimmed = String(text || "").trim();
  if (!trimmed.startsWith("/")) return null;

  const token = trimmed.split(/\s+/)[0].toLowerCase();
  return commands.find((command) => commandNames(command).includes(token)) || null;
}

export function suggestSlashCommands(text, commands) {
  const raw = String(text || "");
  if (!raw.startsWith("/") || /\s/.test(raw)) return [];

  const token = raw.toLowerCase();
  return commands.filter((command) =>
    commandNames(command).some((name) => name.startsWith(token))
  );
}

export function unknownSlashHelp(commands) {
  const names = commands.map((command) => command.name).join(", ");
  return `Unknown slash command. Available: ${names}`;
}
