package org.usagetime.client;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertThrows;

import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import org.junit.Test;

public class SealTest {
    private static final String TOKEN = "correct horse battery staple";
    private static final byte[] NONCE = {0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11};

    // What the Rust implementation produces: crates/common/src/seal.rs, known_vectors.
    private static final String REQUEST = "000102030405060708090a0b179503ff39fe5fd77ac551d416984da9615cdd9e7a5d90beec54189a6255b7a728c41c494f6b8d88aa99ca5fa793c9146a";
    private static final String RESPONSE = "101112131415161718191a1bc30323dfb844b5662d8208648f20bbbc3fd7d66870fc9424fdf8e641";

    private static byte[] utf8(String s) {
        return s.getBytes(StandardCharsets.UTF_8);
    }

    private static String hex(byte[] bytes) {
        StringBuilder s = new StringBuilder();
        for (byte b : bytes) {
            s.append(String.format("%02x", b));
        }
        return s.toString();
    }

    private static byte[] unhex(String s) {
        byte[] out = new byte[s.length() / 2];
        for (int i = 0; i < out.length; i++) {
            out[i] = (byte) Integer.parseInt(s.substring(2 * i, 2 * i + 2), 16);
        }
        return out;
    }

    @Test
    public void sealsARequestExactlyAsTheServerExpects() throws Exception {
        Seal seal = new Seal(TOKEN);
        assertEquals(REQUEST, hex(seal.sealRequest(NONCE, utf8("{\"device\":{\"id\":\"d\"},\"events\":[]}"))));
    }

    @Test
    public void opensTheServersAnswer() throws Exception {
        assertEquals("{\"stored\":0}", new String(new Seal(TOKEN).openResponse(NONCE, unhex(RESPONSE)), StandardCharsets.UTF_8));
    }

    @Test
    public void refusesAnAnswerMadeWithoutTheToken() throws Exception {
        Seal ours = new Seal(TOKEN);
        Seal theirs = new Seal("guess");
        byte[] answer = theirs.sealResponse(Seal.nonce(), NONCE, utf8("{\"stored\":1}"));
        assertArrayEquals(utf8("{\"stored\":1}"), theirs.openResponse(NONCE, answer));
        assertThrows(GeneralSecurityException.class, () -> ours.openResponse(NONCE, answer));
        assertThrows(GeneralSecurityException.class, () -> ours.openResponse(NONCE, utf8("{\"stored\":1}")));
        assertThrows(GeneralSecurityException.class, () -> ours.openResponse(NONCE, new byte[0]));
    }

    @Test
    public void refusesAnAnswerToAnotherRequestAndARequestSentBack() throws Exception {
        Seal seal = new Seal(TOKEN);
        byte[] other = Seal.nonce();
        assertThrows(GeneralSecurityException.class, () -> seal.openResponse(other, unhex(RESPONSE)));
        assertThrows(GeneralSecurityException.class, () -> seal.openResponse(NONCE, unhex(REQUEST)));
        byte[] bent = unhex(RESPONSE);
        bent[bent.length - 1] ^= 1;
        assertThrows(GeneralSecurityException.class, () -> seal.openResponse(NONCE, bent));
    }
}
