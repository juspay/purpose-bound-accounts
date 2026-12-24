Feature: Available balance in the admin UI

  Scenario: The normal account page shows what a pending transfer leaves available
    Given a normal account exists for holder "as-ui-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "as-ui-01" with origin IFSC "HDFC0097001" and account number "9097001001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination, set amount 2000, mark as pending, and submit
    Then the normal account page shows available balance as "30.00"

  Scenario: The PB account page shows what a pending reversal leaves available
    Given a normal account exists for holder "as-ui-02"
    And the normal account has balance 5000
    And a "health" account exists for holder "as-ui-02" with origin IFSC "HDFC0097002" and account number "9097002001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination and submit a transfer of 2000 paisa
    Then I land on the transfer detail page
    When I open the reverse form for that transfer
    And I select "Hold as pending" mode
    And I submit the reverse form
    Then the PB account page shows available others as "0.00"
    And the PB account page shows available total as "0.00"
