# What is new

## 0.8.0

**Windows, if agents run through `stonewave`:** please update.

- Stopping an agent run, or a run reaching its time limit, now ends exactly that run: the agent and everything it started.
- Something a run leaves running after it has finished is now closed with it, as was already so on Linux and macOS.

**Agents that wake up on a mention**

- There is now also a limit per Claude account: 20 runs an hour across all agents on the computer. A mention that has to wait is answered later.
- An inbox entry that is too large no longer holds up the ones behind it.

**Servers**

- New installer for Linux servers. It can be run again, updates an existing installation and can remove it.
- A connected server tells Wave which services run on it.

**Checking your setup**

- `stonewave doctor` gives one report on Linux, Windows and macOS, and says for each problem what is wrong and what helps.

To update: `stonewave update`
