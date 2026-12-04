# Usage: elixir driver.exs <expert|elp> <server-binary> <project-dir>
# Writes a one-warning edit into <project-dir> first, so point it at a copy of the fixture.
# Prints one JSON summary line on stdout. Server stderr passes through to stderr.

defmodule Lsp do
  @servers %{
    "expert" => %{
      args: ["--stdio"],
      file: "lib/toy_mix/application.ex",
      lang: "elixir",
      probes: %{
        hover: {6, "start_link", 2},
        completion: {6, "Supervisor.", 11},
        definition: {6, "Counter]", 1},
        references: {6, "Counter]", 1}
      },
      opened: [{"start(_type, _args)", "start(_type, args)"}],
      messy: [{"([ToyMix.Counter], strategy: :one", "(  [ToyMix.Counter],strategy:   :one"}],
      broken: [{"([ToyMix.Counter],", "([ToyMix.Counter,"}]
    },
    "elp" => %{
      args: ["server"],
      file: "src/toy_rebar3_sup.erl",
      lang: "erlang",
      probes: %{
        hover: {6, "start_link", 2},
        completion: {6, "supervisor:", 11},
        definition: {9, "{toy_rebar3_counter", 3},
        references: {5, "start_link", 2}
      },
      opened: [{"init([]) ->", "init(Args) ->"}],
      messy: [{~S"{ok, {#{strategy => one_for_one}, [Counter]}}.", ~S"{ok,{#{strategy=>one_for_one},[Counter]}}."}],
      broken: [{"[Counter]}}.", "[Counter}}."}]
    }
  }

  def main([name, bin, dir]) do
    cfg = Map.fetch!(@servers, name)
    root = Path.expand(dir)
    path = Path.join(root, cfg.file)
    uri = "file://" <> path
    disk = File.read!(path)
    text = edit(disk, cfg.opened)
    File.write!(path, text)

    t0 = now()

    port =
      Port.open({:spawn_executable, bin}, [:binary, :exit_status, args: cfg.args, cd: root])

    st = %{
      port: port,
      t0: t0,
      buf: "",
      next: 1,
      replies: %{},
      diags: [],
      progress: %{},
      progress_log: [],
      server_requests: [],
      messages: [],
      exited: nil
    }

    {init, init_ms, st} = call(st, "initialize", init_params(root), 300_000)
    st = notify(st, "initialized", %{})

    st =
      notify(st, "textDocument/didOpen", %{
        textDocument: %{uri: uri, languageId: cfg.lang, version: 1, text: text}
      })

    {_, st} = await(st, &has_diag?(&1, uri, t0, true), 120_000)
    first_diag = Enum.find(Enum.reverse(st.diags), &(&1.uri == uri and &1.n > 0))
    first_any = List.last(st.diags)
    {_, st} = await(st, &(map_size(&1.progress) == 0), 300_000)
    st = settle(st, 1500)
    idle_ms = st.progress_log |> Enum.find_value(&(&1[:end] && &1.t))

    {features, st} =
      Enum.map_reduce([:hover, :completion, :definition, :references, :documentSymbol], st, fn f, st ->
        probe(st, f, cfg, uri, text)
      end)

    messy = edit(disk, cfg.messy)
    st = change(st, uri, 2, messy)

    {fmt, fmt_ms, st} =
      call(st, "textDocument/formatting", %{
        textDocument: %{uri: uri},
        options: %{tabSize: 2, insertSpaces: true}
      }, 30_000)

    fmt_n = if is_list(fmt[:result]), do: length(fmt.result), else: 0

    features =
      features ++ [{:formatting, %{ok: fmt_n > 0, ms: fmt_ms, detail: "#{fmt_n} edits", error: fmt[:error]}}]

    broken = edit(disk, cfg.broken)
    t_change = now()
    st = change(st, uri, 3, broken)
    {_, st} = await(st, &Enum.any?(&1.diags, fn d -> error_after?(d, uri, t_change) end), 30_000)
    typing = Enum.find(Enum.reverse(st.diags), &error_after?(&1, uri, t_change))

    typing_res =
      if typing,
        do: %{ok: true, ms: ms(typing.t - t_change), detail: first_message(typing.items)},
        else: %{ok: false, ms: nil, detail: "no error diagnostic within 30 s"}

    {_, shut_ms, st} = call(st, "shutdown", nil, 10_000)
    st = notify(st, "exit", nil)
    {_, st} = await(st, &(&1.exited != nil), 5_000)

    unless st.exited do
      {:os_pid, pid} = Port.info(port, :os_pid)
      System.cmd("kill", ["-9", Integer.to_string(pid)])
    end

    summary = %{
      server: name,
      server_info: get_in(init, [:result, "serverInfo"]),
      capabilities: init |> get_in([:result, "capabilities"]) |> Kernel.||(%{}) |> Map.keys() |> Enum.sort(),
      initialize_ms: init_ms,
      first_diagnostics_any_ms: first_any && ms(first_any.t - t0),
      first_diagnostics_file_ms: first_diag && ms(first_diag.t - t0),
      first_diagnostics_file: first_diag && "#{first_diag.n}: #{first_message(first_diag.items)}",
      progress_idle_ms: idle_ms,
      features: Map.new(features ++ [{:typing_diagnostics, typing_res}]),
      shutdown_ms: shut_ms,
      exit_status: st.exited,
      progress: Enum.reverse(st.progress_log),
      server_requests: st.server_requests |> Enum.reverse() |> Enum.uniq(),
      show_messages: Enum.reverse(st.messages)
    }

    IO.puts(JSON.encode!(summary))
  end

  defp init_params(root) do
    %{
      processId: String.to_integer(System.pid()),
      rootUri: "file://" <> root,
      rootPath: root,
      workspaceFolders: [%{uri: "file://" <> root, name: Path.basename(root)}],
      clientInfo: %{name: "p2-lsp-driver"},
      capabilities: %{
        window: %{workDoneProgress: true},
        workspace: %{configuration: true, workspaceFolders: true},
        textDocument: %{
          synchronization: %{didSave: true, dynamicRegistration: false},
          publishDiagnostics: %{relatedInformation: true},
          hover: %{contentFormat: ["markdown", "plaintext"]},
          completion: %{completionItem: %{snippetSupport: true}},
          definition: %{linkSupport: true},
          references: %{},
          formatting: %{},
          documentSymbol: %{hierarchicalDocumentSymbolSupport: true}
        }
      }
    }
  end

  defp probe(st, :documentSymbol, _cfg, uri, _text) do
    {r, t, st} = call(st, "textDocument/documentSymbol", %{textDocument: %{uri: uri}}, 30_000)
    names = (r[:result] || []) |> Enum.map(& &1["name"])
    {{:documentSymbol, %{ok: names != [], ms: t, detail: Enum.join(names, ","), error: r[:error]}}, st}
  end

  defp probe(st, f, cfg, uri, text) do
    {line, token, off} = cfg.probes[f]
    l = text |> String.split("\n") |> Enum.at(line)
    {col, _} = :binary.match(l, token)
    pos = %{line: line, character: col + off}
    base = %{textDocument: %{uri: uri}, position: pos}

    {method, params} =
      case f do
        :hover -> {"textDocument/hover", base}
        :completion -> {"textDocument/completion", Map.put(base, :context, %{triggerKind: 2, triggerCharacter: String.last(token)})}
        :definition -> {"textDocument/definition", base}
        :references -> {"textDocument/references", Map.put(base, :context, %{includeDeclaration: true})}
      end

    {r, t, st} = call(st, method, params, 30_000)
    {ok, detail} = judge(f, r[:result])
    {{f, %{ok: ok, ms: t, detail: detail, error: r[:error]}}, st}
  end

  defp judge(:hover, nil), do: {false, "null"}

  defp judge(:hover, %{"contents" => c}) do
    s =
      case c do
        %{"value" => v} -> v
        l when is_list(l) -> Enum.map_join(l, " ", &if(is_map(&1), do: &1["value"], else: &1))
        v -> to_string(v)
      end

    {String.trim(s) != "", s |> String.replace(~r/\s+/, " ") |> String.slice(0, 80)}
  end

  defp judge(:completion, r) do
    items = if is_map(r), do: r["items"] || [], else: r || []
    {items != [], "#{length(items)} items: " <> (items |> Enum.take(5) |> Enum.map_join(",", & &1["label"]))}
  end

  defp judge(_, r) do
    locs = if is_map(r), do: [r], else: r || []

    targets =
      Enum.map(locs, fn l ->
        u = l["uri"] || l["targetUri"]
        rng = l["range"] || l["targetSelectionRange"]
        "#{Path.basename(u)}:#{rng["start"]["line"] + 1}"
      end)

    {targets != [], Enum.join(targets, " ")}
  end

  defp error_after?(d, uri, t), do: d.uri == uri and d.t > t and Enum.any?(d.items, &(&1["severity"] == 1))

  defp first_message([d | _]), do: d["message"] |> String.split("\n") |> hd() |> String.slice(0, 100)

  defp edit(text, pairs), do: Enum.reduce(pairs, text, fn {a, b}, t -> String.replace(t, a, b) end)

  defp change(st, uri, v, text) do
    notify(st, "textDocument/didChange", %{
      textDocument: %{uri: uri, version: v},
      contentChanges: [%{text: text}]
    })
  end

  defp has_diag?(st, uri, after_t, nonempty) do
    Enum.any?(st.diags, &(&1.uri == uri and &1.t > after_t and (not nonempty or &1.n > 0)))
  end

  defp now, do: System.monotonic_time(:microsecond)
  defp ms(us), do: Float.round(us / 1000, 1)

  defp write(st, msg) do
    body = JSON.encode!(Map.put(msg, :jsonrpc, "2.0"))
    Port.command(st.port, ["Content-Length: ", Integer.to_string(byte_size(body)), "\r\n\r\n", body])
    st
  end

  defp notify(st, method, params), do: write(st, %{method: method, params: params})

  defp call(st, method, params, timeout) do
    id = st.next
    st = write(%{st | next: id + 1}, %{id: id, method: method, params: params})
    t = now()
    {_, st} = await(st, &Map.has_key?(&1.replies, id), timeout)
    dt = ms(now() - t)

    case Map.get(st.replies, id) do
      nil -> {%{error: "timeout"}, nil, st}
      r -> {r, dt, st}
    end
  end

  defp settle(st, quiet_ms) do
    case await(st, fn _ -> false end, quiet_ms) do
      {:timeout, st} -> st
      {_, st} -> st
    end
  end

  defp await(st, pred, timeout), do: await_until(st, pred, now() + timeout * 1000)

  defp await_until(st, pred, deadline) do
    cond do
      pred.(st) ->
        {:ok, st}

      st.exited ->
        {:exited, st}

      true ->
        port = st.port
        left = max(div(deadline - now(), 1000), 0)

        receive do
          {^port, {:data, d}} -> await_until(drain(%{st | buf: st.buf <> d}), pred, deadline)
          {^port, {:exit_status, s}} -> {:exited, %{st | exited: s}}
        after
          left -> {:timeout, st}
        end
    end
  end

  defp drain(st) do
    with [head, rest] <- :binary.split(st.buf, "\r\n\r\n"),
         [_, len] <- Regex.run(~r/Content-Length: *(\d+)/i, head),
         len = String.to_integer(len),
         true <- byte_size(rest) >= len do
      <<body::binary-size(^len), tail::binary>> = rest
      drain(handle(%{st | buf: tail}, JSON.decode!(body)))
    else
      _ -> st
    end
  end

  defp handle(st, %{"id" => id, "method" => m} = msg) do
    result =
      case m do
        "workspace/configuration" -> Enum.map(msg["params"]["items"], fn _ -> nil end)
        _ -> nil
      end

    st = write(st, %{id: id, result: result})
    %{st | server_requests: [m | st.server_requests]}
  end

  defp handle(st, %{"id" => id} = msg) do
    %{st | replies: Map.put(st.replies, id, %{result: msg["result"], error: msg["error"]})}
  end

  defp handle(st, %{"method" => "textDocument/publishDiagnostics", "params" => p}) do
    d = %{t: now(), uri: p["uri"], n: length(p["diagnostics"]), items: p["diagnostics"]}
    %{st | diags: [d | st.diags]}
  end

  defp handle(st, %{"method" => "$/progress", "params" => %{"token" => tok, "value" => v}}) do
    t = ms(now() - st.t0)

    case v["kind"] do
      "begin" ->
        %{st | progress: Map.put(st.progress, tok, v["title"]), progress_log: [%{t: t, begin: v["title"]} | st.progress_log]}

      "end" ->
        %{st | progress: Map.delete(st.progress, tok), progress_log: [%{t: t, end: st.progress[tok]} | st.progress_log]}

      _ ->
        st
    end
  end

  defp handle(st, %{"method" => "window/showMessage", "params" => p}) do
    %{st | messages: [p["message"] | st.messages]}
  end

  defp handle(st, %{"method" => "window/logMessage", "params" => p}) do
    IO.puts(:stderr, "[log] " <> String.slice(p["message"], 0, 300))
    st
  end

  defp handle(st, _), do: st
end

Lsp.main(System.argv())
