defmodule Toy.Counter do
  use GenServer
  def start_link(_), do: GenServer.start_link(__MODULE__, 0, name: __MODULE__)
  def bump, do: GenServer.call(__MODULE__, :bump)
  def init(n), do: {:ok, n}
  def handle_call(:bump, _, n), do: {:reply, {:v3, n + 1}, n + 1}
end
