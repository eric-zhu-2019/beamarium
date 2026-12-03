defmodule Target.Counter do
  use GenServer
  def start_link(_), do: GenServer.start_link(__MODULE__, 0, name: __MODULE__)
  def bump, do: GenServer.call(__MODULE__, :bump)
  def greet, do: "v1"
  def init(n), do: {:ok, n}
  def handle_call(:bump, _f, n), do: {:reply, n + 1, n + 1}
end
