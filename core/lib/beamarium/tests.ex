defmodule Beamarium.Tests do
  @moduledoc """
  Runs a project's unit tests in a subprocess under the project's own toolchain: `mix test`
  for a Mix project and `rebar3 eunit` for a rebar3 one.

  A run covers the whole project, one file, or the test at one line of a file. Its output
  goes to `notify` as it comes, in whole lines, as `{:tests, %TestOutput{}}`. One
  `{:tests, %Tested{}}` ends it. A project has one run at a time, so a new run ends the one
  before it.
  """
  use GenServer

  alias Beamarium.Build
  alias Beamarium.Protocol.{Tested, TestOutput}

  defmodule Sink do
    @moduledoc false
    defstruct [:id, :notify]

    @ansi ~r/\e\[[0-9;]*[A-Za-z]/

    @doc "Sends `text` on, without colour codes and as valid UTF-8."
    def send_text(_sink, ""), do: :ok

    def send_text(%__MODULE__{id: id, notify: notify}, text) do
      text = text |> String.replace_invalid() |> String.replace(@ansi, "")
      send(notify, {:tests, %TestOutput{id: id, text: text}})
    end

    defimpl Collectable do
      # Only whole lines go on, so a character is never cut in two.
      def into(sink) do
        collect = fn
          rest, {:cont, chunk} ->
            case :binary.split(rest <> chunk, "\n", [:global]) do
              [rest] ->
                rest

              parts ->
                {lines, [rest]} = Enum.split(parts, -1)
                Beamarium.Tests.Sink.send_text(sink, Enum.join(lines, "\n") <> "\n")
                rest
            end

          rest, :done ->
            Beamarium.Tests.Sink.send_text(sink, rest)
            sink

          _rest, :halt ->
            :ok
        end

        {"", collect}
      end
    end
  end

  ## API

  def start_link(_), do: GenServer.start_link(__MODULE__, nil, name: __MODULE__)

  @doc "Starts the run that `request`, a `Beamarium.Protocol.Test`, asks for."
  def run(request, notify), do: GenServer.cast(__MODULE__, {:run, request, notify})

  @doc "Ends the run of `project`, if it has one."
  def stop(project), do: GenServer.cast(__MODULE__, {:stop, project})

  @doc """
  The command for a run of `project`: all its tests, those of `file`, or the one at `line`
  of `file`. An error says why `file` has no tests to run.
  """
  @spec command(atom(), Path.t(), Path.t() | nil, pos_integer() | nil) ::
          {:ok, [String.t()]} | {:error, String.t()}
  def command(kind, _project, nil, _line) when kind in [:mix, :umbrella], do: {:ok, ~w(mix test)}
  def command(:rebar3, _project, nil, _line), do: {:ok, ~w(rebar3 eunit)}

  def command(kind, project, file, line) when kind in [:mix, :umbrella] do
    relative = Path.relative_to(file, project)

    cond do
      String.ends_with?(file, "_test.exs") and is_integer(line) ->
        {:ok, ["mix", "test", "#{relative}:#{line}"]}

      String.ends_with?(file, "_test.exs") ->
        {:ok, ["mix", "test", relative]}

      true ->
        case test_file(relative) do
          nil ->
            {:error, "#{relative} is not a test file."}

          guess ->
            if File.exists?(Path.join(project, guess)),
              do: {:ok, ["mix", "test", guess]},
              else: {:error, "#{relative} has no test file. It would be #{guess}."}
        end
    end
  end

  def command(:rebar3, project, file, line) do
    if Path.extname(file) == ".erl" do
      module = Path.basename(file, ".erl")
      {:ok, ["rebar3", "eunit", eunit_target(module, file, line)]}
    else
      {:error, "#{Path.relative_to(file, project)} is not an Erlang module."}
    end
  end

  # lib/a/b.ex is tested by test/a/b_test.exs, in an umbrella's app as at the top.
  defp test_file(relative) do
    parts = Path.split(relative)

    with ".ex" <- Path.extname(relative),
         index when is_integer(index) <- Enum.find_index(parts, &(&1 == "lib")) do
      parts
      |> List.replace_at(index, "test")
      |> Path.join()
      |> Path.rootname()
      |> Kernel.<>("_test.exs")
    else
      _ -> nil
    end
  end

  @function ~r/^([a-z][A-Za-z0-9_@]*)\s*\(/

  # The test function that `line` is in, when it is in one, and its module otherwise.
  defp eunit_target(module, file, line) do
    name =
      with true <- is_integer(line),
           {:ok, text} <- File.read(file) do
        text
        |> String.split("\n")
        |> Enum.take(line)
        |> Enum.reverse()
        |> Enum.find_value(&(Regex.run(@function, &1) |> List.wrap() |> Enum.at(1)))
      else
        _ -> nil
      end

    cond do
      is_nil(name) -> "--module=#{module}"
      String.ends_with?(name, "_test_") -> "--generator=#{module}:#{name}"
      String.ends_with?(name, "_test") -> "--test=#{module}:#{name}"
      true -> "--module=#{module}"
    end
  end

  ## GenServer

  # project => {pid, monitor, id, notify}
  @impl true
  def init(nil), do: {:ok, %{}}

  @impl true
  def handle_cast({:run, %{project: project} = request, notify}, runs) do
    runs = ended(runs, project, "Another run took its place.")
    {pid, monitor} = spawn_monitor(fn -> work(request, notify) end)
    {:noreply, Map.put(runs, project, {pid, monitor, request.id, notify})}
  end

  def handle_cast({:stop, project}, runs), do: {:noreply, ended(runs, project, "Stopped.")}

  @impl true
  def handle_info({:DOWN, monitor, :process, pid, reason}, runs) do
    case Enum.find(runs, &match?({_, {^pid, ^monitor, _, _}}, &1)) do
      {project, {_, _, id, notify}} ->
        if reason != :normal do
          message = "The test run crashed: #{inspect(reason, limit: 5)}"

          send(
            notify,
            {:tests, %Tested{id: id, project: project, status: nil, ms: 0, error: message}}
          )
        end

        {:noreply, Map.delete(runs, project)}

      nil ->
        {:noreply, runs}
    end
  end

  # Killing the run closes the tool's stdin, which ends the tool.
  defp ended(runs, project, why) do
    case Map.pop(runs, project) do
      {nil, runs} ->
        runs

      {{pid, monitor, id, notify}, runs} ->
        Process.demonitor(monitor, [:flush])
        Process.exit(pid, :kill)
        send(notify, {:tests, %Tested{id: id, project: project, status: nil, ms: 0, error: why}})
        runs
    end
  end

  defp work(%{id: id, project: project, file: file, line: line}, notify) do
    started = System.monotonic_time(:millisecond)
    sink = %Sink{id: id, notify: notify}

    result =
      with {:ok, kind, env} <- Build.context(project),
           {:ok, argv} <- command(kind, project, file, line) do
        Sink.send_text(sink, "$ " <> Enum.join(argv, " ") <> "\n")

        case Build.shell(argv, project, env, mix_env: "test", into: sink) do
          {%Sink{}, status} -> {:ok, status}
          {message, _} when is_binary(message) -> {:error, message}
        end
      else
        :error -> {:error, "This project is not open."}
        {:error, message} -> {:error, message}
      end

    {status, error} =
      case result do
        {:ok, status} -> {status, nil}
        {:error, message} -> {nil, message}
      end

    ms = System.monotonic_time(:millisecond) - started

    send(
      notify,
      {:tests, %Tested{id: id, project: project, status: status, ms: ms, error: error}}
    )
  end
end
