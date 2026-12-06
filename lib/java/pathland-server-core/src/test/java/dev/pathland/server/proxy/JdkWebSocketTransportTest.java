package dev.pathland.server.proxy;

import org.junit.jupiter.api.Test;

import java.net.http.HttpClient;

import static org.junit.jupiter.api.Assertions.assertSame;

/**
 * The default proxy transport must reuse one {@link HttpClient} (and therefore one
 * selector-manager thread) instead of creating a client per origin connection.
 */
class JdkWebSocketTransportTest {

    @Test
    void factorySharesOneHttpClient() {
        JdkWebSocketTransport first =
                (JdkWebSocketTransport) JdkWebSocketTransport.factory().create();
        JdkWebSocketTransport second =
                (JdkWebSocketTransport) JdkWebSocketTransport.factory().create();
        assertSame(first.httpClient(), second.httpClient());
    }

    @Test
    void anInjectedClientIsUsedAsIs() {
        HttpClient client = HttpClient.newHttpClient();
        assertSame(client, new JdkWebSocketTransport(client).httpClient());
    }
}
