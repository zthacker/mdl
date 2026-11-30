defmodule MDL.Test.FileServer do
  @moduledoc false
  # An HTTP server on 127.0.0.1 for the download tests: it serves the
  # bodies it's given by path, 404 for any other path, and keeps each
  # request's method, path and headers. One request a connection, which it
  # then closes, as HTTP/1.1 allows. OTP's own sockets, so no dependency;
  # it's linked to the test that starts it, and stops with it.

  defstruct [:port, :state]

  @doc "Starts serving `files`, a map of path to body, on an unused port."
  def start!(files) do
    {:ok, state} = Agent.start_link(fn -> %{files: files, requests: []} end)

    {:ok, listen} =
      :gen_tcp.listen(0, [:binary, packet: :raw, active: false, ip: {127, 0, 0, 1}])

    {:ok, port} = :inet.port(listen)
    spawn_link(fn -> accept(listen, state) end)
    %__MODULE__{port: port, state: state}
  end

  @doc "The URL of `path` on the server."
  def url(server, path), do: "http://127.0.0.1:#{server.port}#{path}"

  @doc "The requests so far, oldest first: each a map of method, path and headers."
  def requests(server), do: Agent.get(server.state, &Enum.reverse(&1.requests))

  defp accept(listen, state) do
    case :gen_tcp.accept(listen) do
      {:ok, socket} ->
        respond(socket, state)
        accept(listen, state)

      {:error, :closed} ->
        :ok
    end
  end

  defp respond(socket, state) do
    with {:ok, head} <- head(socket, "") do
      [request_line | lines] = String.split(head, "\r\n", trim: true)
      [method, path | _] = String.split(request_line, " ")

      headers =
        for line <- lines, [name, value] <- [String.split(line, ":", parts: 2)] do
          {String.downcase(name), String.trim(value)}
        end

      request = %{method: method, path: path, headers: headers}

      files =
        Agent.get_and_update(state, fn s -> {s.files, %{s | requests: [request | s.requests]}} end)

      response =
        case Map.fetch(files, path) do
          {:ok, body} ->
            [
              "HTTP/1.1 200 OK\r\ncontent-type: application/octet-stream\r\n",
              "content-length: #{byte_size(body)}\r\nconnection: close\r\n\r\n",
              body
            ]

          :error ->
            "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
        end

      :gen_tcp.send(socket, response)
    end

    :gen_tcp.close(socket)
  end

  # The request's line and headers, up to the blank line after them.
  defp head(socket, read) do
    case :binary.split(read, "\r\n\r\n") do
      [head, _body] ->
        {:ok, head}

      [_] ->
        with {:ok, more} <- :gen_tcp.recv(socket, 0, 10_000), do: head(socket, read <> more)
    end
  end
end
