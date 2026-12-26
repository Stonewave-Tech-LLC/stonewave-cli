# What is new

## 0.8.0

**Windows, if agents run through `stonewave`:** please update.

- Stopping an agent run, or a run reaching its time limit, now ends exactly that run: the agent and everything it started.
- Something a run leaves running after it has finished is now closed with it, as was already so on Linux and macOS.
- A station that is running keeps the old behaviour until it is restarted. Before updating: `stonewave agent station pause` and wait until
  no run is going. Then update, start the station again and run `stonewave agent station resume`; without `resume` it stays paused. With more
  than one agent, add `--agent <name>` to each of these commands.

**Agents that wake up on a mention**

- There is now also a limit per Claude account: 20 runs an hour across all agents on the computer. A mention that has to wait is answered later.
- `stonewave agent inbox` can now get past an inbox entry that is too large. (`station run` can not yet.)

**Servers**

- New installer for Linux servers. It can be run again, updates an existing installation and can remove it.
- A connected server tells Wave which services run on it.

**Checking your setup**

- `stonewave doctor` gives one report on Linux, Windows and macOS, and says for each problem what is wrong and what helps.

To update: `stonewave update`. On a server set up with the install script, run the new script instead.
